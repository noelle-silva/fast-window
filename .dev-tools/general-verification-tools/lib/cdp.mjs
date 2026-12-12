/**
 * 原生零依赖 CDP 驱动：连接、导航、求值、等待与诊断采集。
 *
 * 只依赖 Node 内置的 fetch / WebSocket（Node 22+），不引入任何 npm 包。
 * 设计口径：
 *   - navigate() 必须能被 AbortSignal 收口，避免验证器被一个卡死的页面拖住；
 *   - 控制台错误与未捕获 pageerror 都按结构化条目采集，失败时原样上报；
 *   - 浏览器进程始终以 --no-proxy-server 启动，回环地址绝不经过系统代理。
 */
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { spawn, spawnSync } from 'node:child_process'

export class CdpError extends Error {
  constructor(message) {
    super(message)
    this.name = 'CdpError'
  }
}

export function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, ms))
}

function abortError() {
  const error = new Error('操作已取消')
  error.name = 'AbortError'
  return error
}

function describeRemoteObject(argument) {
  if (!argument || typeof argument !== 'object') return String(argument ?? '')
  if (Object.prototype.hasOwnProperty.call(argument, 'value')) {
    const value = argument.value
    if (typeof value === 'string') return value
    try {
      return JSON.stringify(value)
    } catch {
      return String(value)
    }
  }
  if (argument.unserializableValue) return String(argument.unserializableValue)
  return String(argument.description || argument.type || '')
}

export class CdpConnection {
  static async connect(webSocketUrl, { timeoutMs = 10_000 } = {}) {
    const socket = new WebSocket(webSocketUrl)
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        cleanup()
        try {
          socket.close()
        } catch {
          // 关闭一个尚未建立的连接不会影响验证结论
        }
        reject(new CdpError(`连接 CDP WebSocket 超时：${webSocketUrl}`))
      }, timeoutMs)
      const cleanup = () => {
        clearTimeout(timer)
        socket.removeEventListener('open', onOpen)
        socket.removeEventListener('error', onError)
      }
      const onOpen = () => {
        cleanup()
        resolve()
      }
      const onError = () => {
        cleanup()
        reject(new CdpError(`连接 CDP WebSocket 失败：${webSocketUrl}`))
      }
      socket.addEventListener('open', onOpen, { once: true })
      socket.addEventListener('error', onError, { once: true })
    })
    return new CdpConnection(socket)
  }

  constructor(socket) {
    this.socket = socket
    this.nextId = 1
    this.pending = new Map()
    this.listeners = new Map()
    this.closed = false
    socket.addEventListener('message', event => this.handleMessage(event))
    socket.addEventListener('close', () => {
      this.closed = true
      for (const entry of this.pending.values()) {
        clearTimeout(entry.timer)
        entry.reject(new CdpError('CDP 连接已关闭'))
      }
      this.pending.clear()
    })
  }

  handleMessage(event) {
    let message
    try {
      message = JSON.parse(String(event.data))
    } catch {
      return
    }
    if (typeof message.id === 'number') {
      const entry = this.pending.get(message.id)
      if (!entry) return
      this.pending.delete(message.id)
      clearTimeout(entry.timer)
      if (message.error) {
        entry.reject(new CdpError(`${entry.method} 失败：${message.error.message || JSON.stringify(message.error)}`))
      } else {
        entry.resolve(message.result || {})
      }
      return
    }
    if (!message.method) return
    for (const listener of this.listeners.get(message.method) || []) {
      try {
        listener(message.params || {}, message.sessionId)
      } catch {
        // 监听器自身异常不应打断 CDP 消息循环
      }
    }
  }

  send(method, params = {}, { timeoutMs = 30_000, sessionId } = {}) {
    if (this.closed) return Promise.reject(new CdpError(`CDP 连接已关闭，无法执行 ${method}`))
    const id = this.nextId++
    const payload = { id, method, params }
    if (sessionId) payload.sessionId = sessionId
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id)
        reject(new CdpError(`${method} 超时（${timeoutMs}ms）`))
      }, timeoutMs)
      this.pending.set(id, { resolve, reject, timer, method })
      try {
        this.socket.send(JSON.stringify(payload))
      } catch (error) {
        this.pending.delete(id)
        clearTimeout(timer)
        reject(new CdpError(`${method} 发送失败：${error?.message || error}`))
      }
    })
  }

  on(method, listener) {
    if (!this.listeners.has(method)) this.listeners.set(method, new Set())
    this.listeners.get(method).add(listener)
    return () => {
      this.listeners.get(method)?.delete(listener)
    }
  }

  close() {
    if (this.closed) return
    this.closed = true
    try {
      this.socket.close()
    } catch {
      // 已关闭的连接无需再次关闭
    }
  }
}

export async function fetchJson(url, { timeoutMs = 5_000 } = {}) {
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), timeoutMs)
  try {
    const response = await fetch(url, { cache: 'no-store', signal: controller.signal })
    if (!response.ok) throw new CdpError(`HTTP ${response.status}：${url}`)
    return await response.json()
  } finally {
    clearTimeout(timer)
  }
}

export async function listPageTargets(port, { timeoutMs = 5_000 } = {}) {
  const targets = await fetchJson(`http://127.0.0.1:${port}/json/list`, { timeoutMs })
  if (!Array.isArray(targets)) return []
  return targets.filter(target => target.type === 'page' && target.webSocketDebuggerUrl)
}

export async function waitForPageTarget(port, { timeoutMs = 30_000, intervalMs = 150 } = {}) {
  const deadline = Date.now() + timeoutMs
  let lastError = null
  while (Date.now() < deadline) {
    try {
      const targets = await listPageTargets(port, { timeoutMs: 2_000 })
      if (targets.length > 0) return targets
    } catch (error) {
      lastError = error
    }
    await sleep(intervalMs)
  }
  throw new CdpError(`等待 CDP 页面目标超时（${timeoutMs}ms）${lastError ? `：${lastError.message}` : ''}`)
}

export async function attachPageTarget(target) {
  const connection = await CdpConnection.connect(target.webSocketDebuggerUrl)
  await connection.send('Page.enable')
  await connection.send('Runtime.enable')
  return connection
}

export async function evaluate(connection, expression, { awaitPromise = true, returnByValue = true } = {}) {
  const response = await connection.send('Runtime.evaluate', {
    expression,
    awaitPromise,
    returnByValue,
    userGesture: true,
  })
  if (response.exceptionDetails) {
    const detail = response.exceptionDetails
    throw new CdpError(detail.exception?.description || detail.text || '页面求值抛出异常')
  }
  return response.result ? response.result.value : undefined
}

/**
 * 导航并等待 load 事件。
 *
 * AbortSignal 在等待期间随时可以取消：一旦取消，立即解除事件监听并拒绝，
 * 之后迟到的 load 事件不会再影响调用方。
 */
export async function navigate(connection, url, { timeoutMs = 30_000, signal } = {}) {
  if (signal?.aborted) throw abortError()

  let cleanup = () => {}
  const loaded = new Promise((resolve, reject) => {
    const off = connection.on('Page.loadEventFired', () => {
      cleanup()
      resolve()
    })
    const onAbort = () => {
      cleanup()
      reject(abortError())
    }
    const timer = setTimeout(() => {
      cleanup()
      reject(new CdpError(`页面导航超时（${timeoutMs}ms）：${url}`))
    }, timeoutMs)
    cleanup = () => {
      off()
      clearTimeout(timer)
      signal?.removeEventListener('abort', onAbort)
    }
    signal?.addEventListener('abort', onAbort, { once: true })
  })

  let response
  try {
    response = await connection.send('Page.navigate', { url })
  } catch (error) {
    cleanup()
    throw error
  }
  if (response.errorText) {
    cleanup()
    throw new CdpError(`页面导航失败：${response.errorText}（${url}）`)
  }
  await loaded
}

export async function waitForExpression(
  connection,
  expression,
  { timeoutMs = 15_000, intervalMs = 100, signal, description = expression } = {},
) {
  const deadline = Date.now() + timeoutMs
  let lastError = null
  while (Date.now() < deadline) {
    if (signal?.aborted) throw abortError()
    try {
      const value = await evaluate(connection, expression)
      if (value) return value
    } catch (error) {
      lastError = error
    }
    await sleep(intervalMs)
  }
  throw new CdpError(`等待页面条件超时（${timeoutMs}ms）：${description}${lastError ? `；最后错误：${lastError.message}` : ''}`)
}

/** 运行一段返回布尔值的 DOM 表达式；元素不存在时返回 false 而不是抛错。 */
export async function clickByAriaLabel(connection, label) {
  const clicked = await evaluate(connection, `(() => {
    const el = Array.from(document.querySelectorAll('[aria-label]'))
      .find(node => node.getAttribute('aria-label') === ${JSON.stringify(label)})
    if (!el) return false
    el.click()
    return true
  })()`)
  if (clicked !== true) throw new CdpError(`未找到可点击元素：aria-label=${label}`)
}

export async function clickByText(connection, selector, text) {
  const clicked = await evaluate(connection, `(() => {
    const nodes = Array.from(document.querySelectorAll(${JSON.stringify(selector)}))
    const el = nodes.find(node => (node.textContent || '').trim() === ${JSON.stringify(text)})
    if (!el) return false
    el.click()
    return true
  })()`)
  if (clicked !== true) throw new CdpError(`未找到可点击元素：${selector} = ${text}`)
}

/** React 受控输入必须走原生 value setter，否则 onChange 不会收到新值。 */
export async function setInputByAriaLabel(connection, label, value) {
  const changed = await evaluate(connection, `(() => {
    const el = Array.from(document.querySelectorAll('input'))
      .find(node => node.getAttribute('aria-label') === ${JSON.stringify(label)})
    if (!el) return false
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set
    setter.call(el, ${JSON.stringify(value)})
    el.dispatchEvent(new Event('input', { bubbles: true }))
    return true
  })()`)
  if (changed !== true) throw new CdpError(`未找到输入框：aria-label=${label}`)
}

export async function bodyText(connection) {
  return String(await evaluate(connection, 'document.body ? document.body.innerText : ""') || '')
}

export async function countBySelector(connection, selector) {
  return Number(await evaluate(connection, `document.querySelectorAll(${JSON.stringify(selector)}).length`))
}

/**
 * 采集 console.error 与未捕获 pageerror。
 *
 * 返回值中的数组是活引用：验证结束时直接断言长度为 0。
 */
export function collectDiagnostics(connection) {
  const consoleErrors = []
  const consoleWarnings = []
  const pageErrors = []

  const offConsole = connection.on('Runtime.consoleAPICalled', params => {
    const text = (params.args || []).map(describeRemoteObject).join(' ')
    if (params.type === 'error') consoleErrors.push(text)
    else if (params.type === 'warning') consoleWarnings.push(text)
  })
  const offException = connection.on('Runtime.exceptionThrown', params => {
    const detail = params.exceptionDetails || {}
    pageErrors.push({
      text: detail.exception?.description || detail.text || '未知未捕获异常',
      url: detail.url || '',
      lineNumber: typeof detail.lineNumber === 'number' ? detail.lineNumber + 1 : null,
    })
  })

  return {
    consoleErrors,
    consoleWarnings,
    pageErrors,
    dispose() {
      offConsole()
      offException()
    },
  }
}

const WINDOWS_BROWSER_CANDIDATES = [
  process.env['PROGRAMFILES(X86)'] && path.join(process.env['PROGRAMFILES(X86)'], 'Microsoft/Edge/Application/msedge.exe'),
  process.env.PROGRAMFILES && path.join(process.env.PROGRAMFILES, 'Microsoft/Edge/Application/msedge.exe'),
  process.env.PROGRAMFILES && path.join(process.env.PROGRAMFILES, 'Google/Chrome/Application/chrome.exe'),
  process.env['PROGRAMFILES(X86)'] && path.join(process.env['PROGRAMFILES(X86)'], 'Google/Chrome/Application/chrome.exe'),
  process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'Google/Chrome/Application/chrome.exe'),
]

export function resolveBrowserExecutable(env = process.env) {
  const explicit = [env.FAST_WINDOW_CDP_BROWSER, env.CHROME_PATH, env.EDGE_PATH]
  for (const candidate of explicit) {
    if (candidate && fs.existsSync(candidate)) return candidate
  }
  for (const candidate of WINDOWS_BROWSER_CANDIDATES) {
    if (candidate && fs.existsSync(candidate)) return candidate
  }
  return null
}

function readDevToolsActivePort(profileDir) {
  const file = path.join(profileDir, 'DevToolsActivePort')
  if (!fs.existsSync(file)) return null
  const lines = fs.readFileSync(file, 'utf8').split(/\r?\n/).map(line => line.trim()).filter(Boolean)
  const port = Number(lines[0])
  if (!Number.isInteger(port) || port < 1 || port > 65535) return null
  return { port, browserPath: lines[1] || '' }
}

async function waitForDevToolsActivePort(profileDir, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const active = readDevToolsActivePort(profileDir)
    if (active) return active
    await sleep(100)
  }
  throw new CdpError(`等待浏览器 DevToolsActivePort 超时：${profileDir}`)
}

/**
 * 启动无头 Chromium/Edge。
 *
 * 端口交给浏览器自己选（--remote-debugging-port=0），再读 DevToolsActivePort，
 * 这样租约内不额外占用一个固定端口，也不会与宿主机既有调试端口撞车。
 */
export async function launchHeadlessBrowser({ executablePath, profileDir, extraArgs = [] }) {
  if (!executablePath || !fs.existsSync(executablePath)) {
    throw new CdpError('未找到可用的 Chromium/Edge 可执行文件；可用 FAST_WINDOW_CDP_BROWSER 指定')
  }
  fs.mkdirSync(profileDir, { recursive: true })
  const activePortFile = path.join(profileDir, 'DevToolsActivePort')
  if (fs.existsSync(activePortFile)) fs.rmSync(activePortFile, { force: true })

  const args = [
    '--headless=new',
    '--disable-gpu',
    '--disable-extensions',
    '--no-first-run',
    '--no-default-browser-check',
    '--no-proxy-server',
    '--remote-allow-origins=*',
    '--remote-debugging-port=0',
    `--user-data-dir=${path.resolve(profileDir)}`,
    '--window-size=1280,900',
    '--hide-scrollbars',
    'about:blank',
    ...extraArgs,
  ]
  const stderrTail = []
  const child = spawn(executablePath, args, {
    stdio: ['ignore', 'ignore', 'pipe'],
    windowsHide: true,
  })
  child.stderr.on('data', chunk => {
    stderrTail.push(String(chunk))
    if (stderrTail.length > 80) stderrTail.shift()
  })

  let exited = false
  const exitedPromise = new Promise(resolve => {
    child.once('exit', code => {
      exited = true
      resolve(code)
    })
  })

  try {
    const active = await waitForDevToolsActivePort(profileDir, 20_000)
    return {
      child,
      port: active.port,
      executablePath,
      profileDir,
      stderrTail,
      async close() {
        if (!exited) {
          if (process.platform === 'win32') {
            spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { windowsHide: true })
          } else {
            child.kill('SIGKILL')
          }
        }
        await Promise.race([exitedPromise, sleep(5_000)])
      },
    }
  } catch (error) {
    if (!exited && process.platform === 'win32') {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { windowsHide: true })
    } else if (!exited) {
      child.kill('SIGKILL')
    }
    const tail = stderrTail.join('').trim()
    throw new CdpError(`${error.message}${tail ? `\n浏览器 stderr:\n${tail}` : ''}`)
  }
}
