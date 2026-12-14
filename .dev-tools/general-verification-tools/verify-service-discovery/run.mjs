#!/usr/bin/env node
/**
 * verify-service-discovery：FastWindow 服务发现与直连协议实机模拟应用验收原子（A01-A08）。
 *
 * 在 eucli-inst 隔离租约内拉起真实 fast-window.exe 与 fwin.exe，
 * 并通过模拟消费方 / 模拟提供方应用完整验收：
 *   - A01 多应用静态发现、零运行时探测、按需图标；
 *   - A02 损坏文件 / 错误单项 / 同三元组重复项隔离与合法兄弟项可用；
 *   - A03 多提供方、多版本分组、跳过发现精确连接、缺失版本不替换；
 *   - A04 声明变更（增项 / 改版本 / 撤下末项 / 恢复）读时最新无残留；
 *   - A05 未运行 / 启动中 / 控制通道未就绪即时反馈、3 秒超时上限与零重试；
 *   - A06 多结构嵌套连接对象原样转交、FW_HOST_/FW_APP_ 归属区分、非法响应与伪造错误拦截、零日志落盘泄露；
 *   - A07 消费方会话内存复用、普通业务错不驱逐缓存、>3s 直连业务不受限、提供方重启后被动失效重取；
 *   - A08 双宿主多实例隔离、独立进程不串用、受管启动统一注入 FW_HOST_SERVICE_*（无 Quick Bar 特判、无旧变量）；
 *   - 旧协议路由（/capabilities、/capability/invoke、/capability/query-options、/v1/capabilities/*）与 fwin cap / capability 彻底退役，fwin 宿主快捷命令实时查询与环境变量全量脱敏闭环。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import crypto from 'node:crypto'
import fs from 'node:fs'
import net from 'node:net'
import path from 'node:path'
import process from 'node:process'
import { spawn, spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { ensureHostBinaries } from '../lib/host-binary.mjs'
import {
  attachPageTarget,
  collectDiagnostics,
  evaluate,
  listPageTargets,
  waitForExpression,
} from '../lib/cdp.mjs'
import {
  VerificationError,
  assertGitStatusUnchanged,
  assertLeaseReleased,
  assertNodeModules,
  assertRepoRoot,
  captureGitStatus,
  createRunResultFile,
  fail,
  formatDuration,
  pass,
  readRunResult,
  removeRunResult,
  runEucliInst,
  writeEvidence,
  writeRunResult,
} from '../lib/runtime.mjs'
import { processesMentioning, waitForPortClosed } from '../lib/process-probe.mjs'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
const MANIFEST_PATH = 'launch/eucli-inst-host.toml'
const RESULT_ENV = 'FAST_WINDOW_VERIFY_SD_RESULT_FILE'
const FW_DEV_BIN_ENV = 'FAST_WINDOW_VERIFY_SD_FW_DEV_BIN'
const HOST_BIN_ENV = 'FAST_WINDOW_VERIFY_SD_HOST_BIN'
const MANAGED_FLAG = '--managed'
const SKIP_BUILD_FLAG = '--skip-build'

const RUNNER_RUST_SOURCE = `
use std::process::{Command, Stdio};

fn main() {
    let exe = std::env::current_exe().expect("current_exe");
    let script = exe.parent().expect("parent").join("app.mjs");
    let node_bin = std::env::var("FW_SIM_NODE_BIN").unwrap_or_else(|_| "node".to_string());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let status = Command::new(node_bin)
        .arg(script)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .expect("spawn simulated app node script");
    std::process::exit(status.code().unwrap_or(1));
}
`

function requireEnv(name) {
  const value = String(process.env[name] || '').trim()
  if (!value) throw new VerificationError(`缺少环境变量 ${name}`)
  return value
}

function readPort(name) {
  const raw = requireEnv(name)
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1024 || port > 65535) {
    throw new VerificationError(`${name} 不是合法端口：${raw}`)
  }
  return port
}

function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, ms))
}

async function waitFor(check, { timeoutMs = 15_000, intervalMs = 100, description = '条件' } = {}) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const value = await check()
    if (value) return value
    await sleep(intervalMs)
  }
  throw new VerificationError(`等待超时（${timeoutMs}ms）：${description}`)
}

function reserveLoopbackPort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer()
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      server.close(err => (err ? reject(err) : resolve(port)))
    })
  })
}

function compileRunnerExe(tempDir) {
  const buildDir = path.join(tempDir, 'sim-runner-build')
  fs.mkdirSync(buildDir, { recursive: true })
  const srcPath = path.join(buildDir, 'runner.rs')
  const exePath = path.join(buildDir, 'sim-runner.exe')
  fs.writeFileSync(srcPath, RUNNER_RUST_SOURCE, 'utf8')
  const res = spawnSync('rustc', ['--edition=2021', '-O', srcPath, '-o', exePath], {
    encoding: 'utf8',
    windowsHide: true,
    timeout: 60_000,
  })
  if (res.error || res.status !== 0) {
    throw new VerificationError(
      `编译模拟应用启动器失败：${res.error?.message || res.stderr || res.stdout}`,
    )
  }
  return exePath
}

function runFwDev(binaryPath, port, args) {
  const result = spawnSync(binaryPath, ['--port', String(port), ...args], {
    encoding: 'utf8',
    windowsHide: true,
    timeout: 20_000,
  })
  if (result.error) throw new VerificationError(`无法执行 fw-dev：${result.error.message}`)
  return {
    status: result.status,
    stdout: String(result.stdout || ''),
    stderr: String(result.stderr || ''),
  }
}

async function postHostAction(devConsolePort, action, target = '') {
  const res = await fetch(`http://127.0.0.1:${devConsolePort}/actions`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ action, target }),
  })
  const json = await res.json()
  return { status: res.status, body: json }
}

function assertCondition(cond, message) {
  if (!cond) throw new VerificationError(message)
}

function createSimApp(root, runnerExe, {
  id,
  dirName = id,
  name,
  appType = 'desktop-app',
  service = null,
  capabilitiesJson = null,
  iconSvg = null,
  iconText = null,
  commands = [],
  scriptSource,
}) {
  const packageDir = path.join(root, dirName, 'package')
  fs.mkdirSync(packageDir, { recursive: true })
  const packageIcon = iconSvg ? { icon: 'assets/icon.svg' } : (iconText ? { icon: iconText } : {})
  const manifest = {
    type: appType,
    id,
    name,
    version: '1.0.0',
    package: { windowsExecutable: `${id}.exe`, ...packageIcon },
    ...(service ? { service } : {}),
    ...(commands.length > 0 ? { commands } : {}),
  }
  fs.writeFileSync(path.join(packageDir, 'fw-app.json'), `${JSON.stringify(manifest, null, 2)}\n`, 'utf8')
  if (capabilitiesJson !== null) {
    fs.writeFileSync(path.join(packageDir, 'fw-capabilities.json'), capabilitiesJson, 'utf8')
  }
  if (iconSvg) {
    fs.mkdirSync(path.join(packageDir, 'assets'), { recursive: true })
    fs.writeFileSync(path.join(packageDir, 'assets', 'icon.svg'), iconSvg, 'utf8')
  }
  const exePath = path.join(packageDir, `${id}.exe`)
  fs.copyFileSync(runnerExe, exePath)
  fs.writeFileSync(path.join(packageDir, 'app.mjs'), scriptSource, 'utf8')
  return { id, packageDir, exePath }
}

function consumerAppScript(stateFile) {
  return `
import fs from 'node:fs'
import http from 'node:http'

const STATE_FILE = ${JSON.stringify(stateFile)}
const hostUrl = process.env.FW_HOST_SERVICE_URL || ''
const hostToken = process.env.FW_HOST_SERVICE_TOKEN || ''
const legacyUrl = process.env.FW_HOST_CAPABILITY_URL || ''
const legacyToken = process.env.FW_HOST_CAPABILITY_TOKEN || ''
const controlToken = 'sim-consumer-ctrl-' + process.pid

const controlServer = http.createServer((req, res) => {
  if (req.headers['x-fw-control-token'] !== controlToken) {
    res.writeHead(401, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ ok: false }))
    return
  }
  let body = ''
  req.on('data', chunk => { body += chunk })
  req.on('end', () => {
    const payload = JSON.parse(body || '{}')
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ ok: true }))
    if (payload.action === 'close') {
      setTimeout(() => process.exit(0), 20)
    }
  })
})

const driverServer = http.createServer((req, res) => {
  let body = ''
  req.on('data', chunk => { body += chunk })
  req.on('end', async () => {
    try {
      const cmd = JSON.parse(body || '{}')
      if (cmd.op === 'host-fetch') {
        const headers = {}
        const token = cmd.overrideToken !== undefined ? cmd.overrideToken : hostToken
        if (token) headers['X-FW-Control-Token'] = token
        if (cmd.method === 'POST') headers['Content-Type'] = 'application/json'
        const started = Date.now()
        const response = await fetch(hostUrl + cmd.path, {
          method: cmd.method || 'GET',
          headers,
          body: cmd.method === 'POST' ? JSON.stringify(cmd.body ?? {}) : undefined,
        })
        const elapsedMs = Date.now() - started
        const text = await response.text()
        let json = null
        try { json = JSON.parse(text) } catch {}
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({ status: response.status, elapsedMs, json, text }))
        return
      }
      if (cmd.op === 'direct-call') {
        const started = Date.now()
        const response = await fetch(cmd.url, {
          method: 'POST',
          headers: {
            'Content-Type': 'application/json',
            ...(cmd.bearer ? { Authorization: 'Bearer ' + cmd.bearer } : {}),
          },
          body: JSON.stringify(cmd.body ?? {}),
        })
        const elapsedMs = Date.now() - started
        const json = await response.json()
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({ status: response.status, elapsedMs, json }))
        return
      }
      res.writeHead(400, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ error: 'unknown op' }))
    } catch (err) {
      res.writeHead(500, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ error: String(err?.message || err) }))
    }
  })
})

controlServer.listen(0, '127.0.0.1', () => {
  const ctrlPort = controlServer.address().port
  driverServer.listen(0, '127.0.0.1', () => {
    const driverPort = driverServer.address().port
    fs.writeFileSync(STATE_FILE, JSON.stringify({
      pid: process.pid,
      driverPort,
      hasServiceUrl: hostUrl.startsWith('http://127.0.0.1:'),
      hasServiceToken: hostToken.length > 16,
      hostServiceUrl: hostUrl,
      hostServiceTokenLength: hostToken.length,
      hasLegacyUrl: Boolean(legacyUrl),
      hasLegacyToken: Boolean(legacyToken),
    }))
    process.stdout.write(JSON.stringify({
      type: 'fw-app-control-ready',
      control: { url: 'http://127.0.0.1:' + ctrlPort, token: controlToken },
    }) + '\\n')
  })
})
`
}

function providerAppScript({
  mode,
  statsFile,
  businessMarker = 'sim-biz-marker',
  variant = 'default',
  refuseClose = false,
}) {
  return `
import fs from 'node:fs'
import http from 'node:http'
import net from 'node:net'

const MODE = ${JSON.stringify(mode)}
const STATS_FILE = ${JSON.stringify(statsFile)}
const BIZ_MARKER = ${JSON.stringify(businessMarker)}
const VARIANT = ${JSON.stringify(variant)}
const REFUSE_CLOSE = ${JSON.stringify(refuseClose)}
const controlToken = 'sim-provider-ctrl-' + VARIANT + '-' + process.pid

function recordStat(entry) {
  const existing = fs.existsSync(STATS_FILE) ? JSON.parse(fs.readFileSync(STATS_FILE, 'utf8')) : []
  existing.push({ ...entry, variant: VARIANT, pid: process.pid, ts: Date.now() })
  fs.writeFileSync(STATS_FILE, JSON.stringify(existing))
}

if (MODE === 'starting') {
  // 保持 stdout 打开但不输出 fw-app-control-ready，模拟启动中
  setInterval(() => {}, 60_000)
} else if (MODE === 'noctrl') {
  // 上报窗口位置但不上报 control-ready，模拟运行中但控制通道未就绪
  process.stdout.write(JSON.stringify({
    type: 'fw-app-window-bounds',
    windowBounds: { x: 100, y: 100, width: 600, height: 400 },
  }) + '\\n')
  setInterval(() => {}, 60_000)
} else if (MODE === 'keepalive-delay') {
  // 原始 TCP 服务器：发完完整 HTTP 响应（Content-Length 与 chunked+trailer）后刻意延迟 4.5 秒再关连接
  const heldTimers = new Set()
  const rawControlServer = net.createServer(socket => {
    socket.on('error', () => {})
    let buf = Buffer.alloc(0)
    socket.on('data', chunk => {
      buf = Buffer.concat([buf, chunk])
      const split = buf.indexOf('\\r\\n\\r\\n')
      if (split === -1) return
      const headText = buf.subarray(0, split).toString('utf8')
      const tokenMatch = /x-fw-control-token:\\s*([^\\r\\n]+)/i.exec(headText)
      const contentLenMatch = /content-length:\\s*(\\d+)/i.exec(headText)
      const contentLen = contentLenMatch ? Number(contentLenMatch[1]) : 0
      if (buf.length < split + 4 + contentLen) return
      if (!tokenMatch || tokenMatch[1].trim() !== controlToken) {
        const resBody = JSON.stringify({ ok: false })
        socket.end(
          'HTTP/1.1 401 Unauthorized\\r\\nContent-Type: application/json\\r\\nContent-Length: '
          + Buffer.byteLength(resBody) + '\\r\\nConnection: close\\r\\n\\r\\n' + resBody,
        )
        return
      }
      const bodyText = buf.subarray(split + 4, split + 4 + contentLen).toString('utf8')
      const payload = JSON.parse(bodyText || '{}')
      if (payload.action === 'close') {
        const resBody = JSON.stringify({ ok: true })
        socket.end(
          'HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nContent-Length: '
          + Buffer.byteLength(resBody) + '\\r\\nConnection: close\\r\\n\\r\\n' + resBody,
        )
        setTimeout(() => process.exit(0), 20)
        return
      }
      if (payload.action === 'getServiceConnection') {
        recordStat({ kind: 'getServiceConnection', protocol: payload.protocol, version: payload.version })
        if (payload.version === '2.0.0') {
          const p1 = '{"connection":{"mode":"chunked-keepalive",'
          const p2 = '"pid":' + process.pid + '}}'
          const raw = 'HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nTransfer-Encoding: chunked\\r\\nConnection: keep-alive\\r\\n\\r\\n'
            + Buffer.byteLength(p1).toString(16) + ';ext=1\\r\\n' + p1 + '\\r\\n'
            + Buffer.byteLength(p2).toString(16) + '\\r\\n' + p2 + '\\r\\n'
            + '0\\r\\nX-Sim-Trailer: done\\r\\n\\r\\n'
          socket.write(raw)
        } else {
          const resBody = JSON.stringify({ connection: { mode: 'content-length-keepalive', pid: process.pid } })
          const raw = 'HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nContent-Length: '
            + Buffer.byteLength(resBody) + '\\r\\nConnection: keep-alive\\r\\n\\r\\n' + resBody
          socket.write(raw)
        }
        const timer = setTimeout(() => {
          heldTimers.delete(timer)
          try { socket.end() } catch {}
        }, 4500)
        heldTimers.add(timer)
        socket.on('close', () => {
          clearTimeout(timer)
          heldTimers.delete(timer)
        })
      }
    })
  })
  rawControlServer.listen(0, '127.0.0.1', () => {
    const ctrlPort = rawControlServer.address().port
    process.stdout.write(JSON.stringify({
      type: 'fw-app-control-ready',
      control: { url: 'http://127.0.0.1:' + ctrlPort, token: controlToken },
    }) + '\\n')
  })
} else {
  const bizServer = http.createServer((req, res) => {
    let body = ''
    req.on('data', chunk => { body += chunk })
    req.on('end', () => {
      const payload = JSON.parse(body || '{}')
      if (req.url === '/business/add') {
        if (req.headers.authorization !== 'Bearer ' + BIZ_MARKER) {
          res.writeHead(401, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({ ok: false, code: 'UNAUTHORIZED' }))
          return
        }
        recordStat({ kind: 'business-add', text: payload.text })
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({ ok: true, saved: payload.text, pid: process.pid }))
        return
      }
      if (req.url === '/business/slow') {
        setTimeout(() => {
          res.writeHead(200, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({ ok: true, slow: true, pid: process.pid }))
        }, 3600)
        return
      }
      if (req.url === '/business/bad-arg') {
        res.writeHead(400, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({ ok: false, code: 'INVALID_ARGUMENT', message: '业务参数不合法' }))
        return
      }
      res.writeHead(404, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ ok: false }))
    })
  })

  const controlServer = http.createServer((req, res) => {
    if (req.headers['x-fw-control-token'] !== controlToken) {
      res.writeHead(401, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ ok: false }))
      return
    }
    let body = ''
    req.on('data', chunk => { body += chunk })
    req.on('end', () => {
      const payload = JSON.parse(body || '{}')
      if (payload.action === 'close') {
        recordStat({ kind: 'close' })
        if (REFUSE_CLOSE) {
          res.writeHead(409, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({ ok: false, error: '模拟旧程序明确拒绝关闭' }))
          return
        }
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({ ok: true }))
        setTimeout(() => process.exit(0), 20)
        return
      }
      if (payload.action === 'describeHostShortcuts') {
        recordStat({ kind: 'describeHostShortcuts' })
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({
          hostShortcuts: [{ id: 'open', title: '实时快捷入口-' + VARIANT }],
        }))
        return
      }
      if (payload.action === 'getServiceConnection') {
        recordStat({ kind: 'getServiceConnection', protocol: payload.protocol, version: payload.version })
        if (MODE === 'hang') {
          // 刻意挂起不回包，由宿主 3 秒上限超时断开
          return
        }
        if (MODE === 'errors') {
          if (payload.version === '1.0.0') {
            res.writeHead(503, { 'Content-Type': 'application/json' })
            res.end(JSON.stringify({ error: { code: 'FW_APP_SERVICE_NOT_READY', message: '模拟业务尚未就绪' } }))
            return
          }
          if (payload.version === '2.0.0') {
            res.writeHead(500, { 'Content-Type': 'application/json' })
            res.end(JSON.stringify({ error: { code: 'FW_APP_CONNECTION_INFO_FAILED', message: '模拟获取连接失败' } }))
            return
          }
          if (payload.version === '3.0.0') {
            res.writeHead(503, { 'Content-Type': 'application/json' })
            res.end(JSON.stringify({ error: { code: 'FW_HOST_APP_NOT_RUNNING', message: '提供方不得伪造宿主错误码' } }))
            return
          }
          res.writeHead(200, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({ connection: 'not-a-json-object' }))
          return
        }
        const bizPort = bizServer.address().port
        if (payload.version === '2.0.0') {
          res.writeHead(200, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({
            connection: {
              transport: 'http-v2',
              endpoint: { host: '127.0.0.1', port: bizPort, path: '/business' },
              nestedMeta: { flags: [true, false, null], revision: 2 },
            },
          }))
          return
        }
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({
          connection: {
            baseUrl: 'http://127.0.0.1:' + bizPort,
            auth: { scheme: 'bearer', token: BIZ_MARKER },
            capabilities: ['add', 'slow'],
            variant: VARIANT,
            pid: process.pid,
          },
        }))
        return
      }
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ ok: true }))
    })
  })

  bizServer.listen(0, '127.0.0.1', () => {
    controlServer.listen(0, '127.0.0.1', () => {
      const ctrlPort = controlServer.address().port
      process.stdout.write(JSON.stringify({
        type: 'fw-app-control-ready',
        control: { url: 'http://127.0.0.1:' + ctrlPort, token: controlToken },
      }) + '\\n')
    })
  })
}
`
}

function serviceAppScript({ variant }) {
  return `
console.log('SIM_SERVICE_READY:' + ${JSON.stringify(variant)} + ':' + process.pid)
setInterval(() => {}, 60_000)
`
}

async function driveConsumer(driverPort, payload) {
  const res = await fetch(`http://127.0.0.1:${driverPort}/`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  })
  return res.json()
}

function collectFilesRecursive(dir) {
  const out = []
  if (!fs.existsSync(dir)) return out
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) out.push(...collectFilesRecursive(full))
    else out.push(full)
  }
  return out
}

function killTree(pid) {
  if (!pid) return
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { windowsHide: true })
  } else {
    try { process.kill(pid, 'SIGKILL') } catch {}
  }
}

async function findHostMainCdpConnection(cdpPort, { timeoutMs = 20_000 } = {}) {
  const deadline = Date.now() + timeoutMs
  let lastError = null
  while (Date.now() < deadline) {
    let targets = []
    try {
      targets = await listPageTargets(cdpPort, { timeoutMs: 2_000 })
    } catch (error) {
      lastError = error
    }
    for (const target of targets) {
      let connection = null
      try {
        connection = await attachPageTarget(target)
        await waitForExpression(
          connection,
          `document.readyState === 'complete' && !!document.querySelector('input[aria-label="搜索应用或插件"]')`,
          { timeoutMs: 4_000, intervalMs: 100, description: '宿主主页挂载' },
        )
        return { target, connection }
      } catch (error) {
        lastError = error
        connection?.close()
      }
    }
    await sleep(250)
  }
  throw new VerificationError(`连接宿主主界面 CDP 超时${lastError ? `：${lastError.message}` : ''}`)
}

async function installToastCapture(connection) {
  await evaluate(connection, `(() => {
    window.__fwCapturedToasts = []
    const recordAlerts = () => {
      for (const el of document.querySelectorAll('[role="alert"]')) {
        const text = (el.textContent || '').trim()
        if (text && window.__fwCapturedToasts[window.__fwCapturedToasts.length - 1] !== text) {
          window.__fwCapturedToasts.push(text)
        }
      }
    }
    if (window.__fwToastObserver) window.__fwToastObserver.disconnect()
    window.__fwToastObserver = new MutationObserver(recordAlerts)
    window.__fwToastObserver.observe(document.body, { childList: true, subtree: true, characterData: true })
    recordAlerts()
  })()`)
}

async function clearCapturedToasts(connection) {
  await evaluate(connection, `(() => { window.__fwCapturedToasts = [] })()`)
}

async function clickHomeListItem(connection, pluginId) {
  const clicked = await evaluate(connection, `(() => {
    const el = document.querySelector('[data-plugin-id=' + ${JSON.stringify(JSON.stringify(pluginId))} + ']')
    if (!el) return false
    el.scrollIntoView({ block: 'center' })
    const rect = el.getBoundingClientRect()
    const x = Math.round(rect.left + Math.max(rect.width / 2, 1))
    const y = Math.round(rect.top + Math.max(rect.height / 2, 1))
    const init = {
      bubbles: true, cancelable: true, composed: true,
      isPrimary: true, pointerType: 'mouse', pointerId: 1,
      button: 0, clientX: x, clientY: y,
    }
    el.dispatchEvent(new PointerEvent('pointerdown', { ...init, buttons: 1 }))
    el.dispatchEvent(new PointerEvent('pointerup', { ...init, buttons: 0 }))
    return true
  })()`)
  assertCondition(clicked === true, `未能在宿主主页找到并点击条目：${pluginId}`)
}

async function waitForCapturedToast(connection, description, { timeoutMs = 4_000 } = {}) {
  return waitFor(async () => {
    const toasts = await evaluate(connection, 'window.__fwCapturedToasts || []')
    return Array.isArray(toasts) && toasts.length > 0 ? toasts[toasts.length - 1] : null
  }, { timeoutMs, intervalMs: 50, description })
}

async function verifyInsideLease(startedAt) {
  const leaseId = requireEnv('EUCLI_INST_LEASE_ID')
  const cdpPortA = readPort('EUCLI_INST_PORT_CDP')
  const devConsolePortA = readPort('EUCLI_INST_PORT_DEV_CONSOLE')
  const dataDirA = path.resolve(requireEnv('EUCLI_INST_DATA_DIR'))
  const tempDir = path.resolve(requireEnv('EUCLI_INST_TEMP_DIR'))
  const fwDevBinary = requireEnv(FW_DEV_BIN_ENV)
  const hostBinarySource = requireEnv(HOST_BIN_ENV)
  const evidenceDir = String(process.env.EUCLI_INST_EVIDENCE_DIR || '').trim()
  const resultFile = String(process.env[RESULT_ENV] || '').trim()

  if (resultFile) {
    writeRunResult(resultFile, {
      phase: 'started',
      leaseId,
      devConsolePort: devConsolePortA,
      dataDir: dataDirA,
      tempDir,
      startedAt: new Date().toISOString(),
    })
  }

  // 把当前 node 路径传给模拟应用启动器（经宿主继承）
  process.env.FW_SIM_NODE_BIN = process.execPath
  const runnerExe = compileRunnerExe(tempDir)
  pass('compiled sim runner', runnerExe)

  const simRoot = path.join(tempDir, 'sim-apps')
  const stateDir = path.join(tempDir, 'sim-state')
  fs.mkdirSync(stateDir, { recursive: true })

  const consumerStateA = path.join(stateDir, 'consumer-a.json')
  const quickBarStateA = path.join(stateDir, 'quick-bar-a.json')
  const providerAStats = path.join(stateDir, 'provider-a-stats.json')
  const providerHangStats = path.join(stateDir, 'provider-hang-stats.json')
  const providerErrStats = path.join(stateDir, 'provider-err-stats.json')
  const providerDupStats = path.join(stateDir, 'provider-dup-stats.json')
  const providerKeepAliveStats = path.join(stateDir, 'provider-keepalive-stats.json')
  const pathSwitchV1Stats = path.join(stateDir, 'path-switch-v1-stats.json')
  const pathSwitchV2Stats = path.join(stateDir, 'path-switch-v2-stats.json')
  const bizMarker = `sim-biz-${crypto.randomBytes(12).toString('hex')}`

  const consumerApp = createSimApp(simRoot, runnerExe, {
    id: 'sim-consumer',
    name: 'Sim Consumer',
    scriptSource: consumerAppScript(consumerStateA),
  })
  const quickBarApp = createSimApp(simRoot, runnerExe, {
    id: 'quick-bar',
    name: 'Sim Quick Bar',
    scriptSource: consumerAppScript(quickBarStateA),
  })
  const providerA = createSimApp(simRoot, runnerExe, {
    id: 'sim-provider-a',
    name: '模拟收藏集',
    iconSvg: '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"></svg>',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [
        { protocol: 'text-selection.actions', version: '1.0.0' },
        { protocol: 'text-selection.actions', version: '2.0.0' },
      ],
    }),
    scriptSource: providerAppScript({ mode: 'healthy', statsFile: providerAStats, businessMarker: bizMarker }),
  })
  const providerStopped = createSimApp(simRoot, runnerExe, {
    id: 'sim-provider-stopped',
    name: '模拟未启动提供方',
    iconText: 'S',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [{ protocol: 'text-selection.actions', version: '1.0.0' }],
    }),
    scriptSource: providerAppScript({ mode: 'healthy', statsFile: path.join(stateDir, 'stopped-stats.json') }),
  })
  const providerStarting = createSimApp(simRoot, runnerExe, {
    id: 'sim-provider-starting',
    name: '模拟启动中提供方',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [{ protocol: 'text-selection.actions', version: '1.0.0' }],
    }),
    scriptSource: providerAppScript({ mode: 'starting', statsFile: path.join(stateDir, 'starting-stats.json') }),
  })
  const providerNoCtrl = createSimApp(simRoot, runnerExe, {
    id: 'sim-provider-noctrl',
    name: '模拟无控制通道提供方',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [{ protocol: 'text-selection.actions', version: '1.0.0' }],
    }),
    scriptSource: providerAppScript({ mode: 'noctrl', statsFile: path.join(stateDir, 'noctrl-stats.json') }),
  })
  const providerHang = createSimApp(simRoot, runnerExe, {
    id: 'sim-provider-hang',
    name: '模拟超时提供方',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [{ protocol: 'text-selection.actions', version: '1.0.0' }],
    }),
    scriptSource: providerAppScript({ mode: 'hang', statsFile: providerHangStats }),
  })
  const providerErrors = createSimApp(simRoot, runnerExe, {
    id: 'sim-provider-errors',
    name: '模拟错误提供方',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [
        { protocol: 'text-selection.actions', version: '1.0.0' },
        { protocol: 'text-selection.actions', version: '2.0.0' },
        { protocol: 'text-selection.actions', version: '3.0.0' },
        { protocol: 'text-selection.actions', version: '4.0.0' },
      ],
    }),
    scriptSource: providerAppScript({ mode: 'errors', statsFile: providerErrStats }),
  })
  const corruptApp = createSimApp(simRoot, runnerExe, {
    id: 'sim-corrupt-file',
    name: '损坏声明应用',
    capabilitiesJson: '{ invalid json !!!',
    scriptSource: providerAppScript({ mode: 'starting', statsFile: path.join(stateDir, 'corrupt-stats.json') }),
  })
  const dupSiblingApp = createSimApp(simRoot, runnerExe, {
    id: 'sim-dup-sibling',
    name: '重复与兄弟共存应用',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [
        { protocol: 'text-selection.actions', version: '1.0.0' },
        { protocol: 'INVALID_PROTO', version: '1.0.0' },
        { protocol: 'text-selection.actions', version: '1.0.0' },
        { protocol: 'text-selection.actions', version: '2.0.0' },
      ],
    }),
    scriptSource: providerAppScript({ mode: 'healthy', statsFile: providerDupStats }),
  })
  const emptyApp = createSimApp(simRoot, runnerExe, {
    id: 'sim-empty-decl',
    name: '空声明应用',
    capabilitiesJson: JSON.stringify({ schemaVersion: '1.0.0', services: [] }),
    scriptSource: providerAppScript({ mode: 'starting', statsFile: path.join(stateDir, 'empty-stats.json') }),
  })
  const shortcutOnlyApp = createSimApp(simRoot, runnerExe, {
    id: 'sim-shortcut-only',
    name: '仅快捷命令应用',
    commands: [{ id: 'open', title: '打开' }],
    scriptSource: providerAppScript({ mode: 'starting', statsFile: path.join(stateDir, 'shortcut-stats.json') }),
  })
  const providerKeepAlive = createSimApp(simRoot, runnerExe, {
    id: 'sim-provider-keepalive',
    name: '模拟延迟关闭提供方',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [
        { protocol: 'text-selection.actions', version: '1.0.0' },
        { protocol: 'text-selection.actions', version: '2.0.0' },
      ],
    }),
    scriptSource: providerAppScript({ mode: 'keepalive-delay', statsFile: providerKeepAliveStats }),
  })
  const pathSwitchV1 = createSimApp(simRoot, runnerExe, {
    id: 'sim-path-switch',
    dirName: 'sim-path-switch-v1',
    name: '路径切换应用 V1',
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [{ protocol: 'text-selection.actions', version: '1.0.0' }],
    }),
    scriptSource: providerAppScript({
      mode: 'healthy',
      statsFile: pathSwitchV1Stats,
      businessMarker: bizMarker,
      variant: 'v1',
      refuseClose: true,
    }),
  })
  const pathSwitchV2 = createSimApp(simRoot, runnerExe, {
    id: 'sim-path-switch',
    dirName: 'sim-path-switch-v2',
    name: '路径切换应用 V2',
    commands: [{ id: 'open', title: '打开路径切换 V2' }],
    capabilitiesJson: JSON.stringify({
      schemaVersion: '1.0.0',
      services: [
        { protocol: 'text-selection.actions', version: '1.0.0' },
        { protocol: 'text-selection.actions', version: '2.0.0' },
      ],
    }),
    scriptSource: providerAppScript({
      mode: 'healthy',
      statsFile: pathSwitchV2Stats,
      businessMarker: bizMarker,
      variant: 'v2',
    }),
  })
  const serviceSwitchV1 = createSimApp(simRoot, runnerExe, {
    id: 'sim-service-switch',
    dirName: 'sim-service-switch-v1',
    name: '路径切换服务 V1',
    appType: 'service-app',
    service: {
      ready: { type: 'log', match: 'SIM_SERVICE_READY', timeoutSeconds: 10 },
      stop: { type: 'terminate' },
    },
    scriptSource: serviceAppScript({ variant: 'v1' }),
  })
  const serviceSwitchV2 = createSimApp(simRoot, runnerExe, {
    id: 'sim-service-switch',
    dirName: 'sim-service-switch-v2',
    name: '路径切换服务 V2',
    appType: 'service-app',
    service: {
      ready: { type: 'log', match: 'SIM_SERVICE_READY', timeoutSeconds: 10 },
      stop: { type: 'terminate' },
    },
    scriptSource: serviceAppScript({ variant: 'v2' }),
  })

  // 注册全部模拟应用到 Host A（路径切换桌面应用与服务类应用均先注册 V1）
  for (const app of [
    consumerApp, quickBarApp, providerA, providerStopped, providerStarting,
    providerNoCtrl, providerHang, providerErrors, corruptApp, dupSiblingApp,
    emptyApp, shortcutOnlyApp, providerKeepAlive, pathSwitchV1, serviceSwitchV1,
  ]) {
    const res = runFwDev(fwDevBinary, devConsolePortA, ['register', app.exePath])
    assertCondition(res.status === 0, `注册 ${app.id} 失败：${res.stdout}\n${res.stderr}`)
  }
  pass('registered all simulated apps on Host A', '15 apps')

  // 验证 fwin 版本号、旧 cap/capability 彻底退役、/v1/capabilities/* 返回 404 以及 env 新变量全量脱敏
  const versionCli = runFwDev(fwDevBinary, devConsolePortA, ['--version', '--json'])
  assertCondition(versionCli.status === 0, `fwin --version 失败：${versionCli.stdout}\n${versionCli.stderr}`)
  const versionJson = JSON.parse(versionCli.stdout)
  assertCondition(
    versionJson?.ok === true && versionJson?.data?.name === 'fwin' && versionJson?.data?.version === '0.3.0',
    `fwin 版本号应为 0.3.0：${versionCli.stdout}`,
  )
  for (const retiredArgs of [
    ['capability', 'sim-provider-a'],
    ['cap'],
    ['cap', 'list', 'sim-provider-a'],
    ['cap', 'options', 'sim-provider-a', 'ask', '--source', 'models'],
    ['cap', 'invoke', 'sim-provider-a', 'ask'],
  ]) {
    const res = runFwDev(fwDevBinary, devConsolePortA, [...retiredArgs, '--json'])
    assertCondition(
      res.status === 2,
      `fwin ${retiredArgs.join(' ')} 应彻底退役并返回退出码 2：status=${res.status} out=${res.stdout} err=${res.stderr}`,
    )
  }
  for (const retiredRoute of ['/v1/capabilities/list', '/v1/capabilities/options', '/v1/capabilities/invoke']) {
    const res = await fetch(`http://127.0.0.1:${devConsolePortA}${retiredRoute}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: '{}',
    })
    assertCondition(
      res.status === 404,
      `宿主控制面已退役路由 ${retiredRoute} 必须返回 404，实际 HTTP ${res.status}`,
    )
  }
  for (const envArgs of [['env', '--json'], ['host', 'env', '--json']]) {
    const envCli = runFwDev(fwDevBinary, devConsolePortA, envArgs)
    assertCondition(envCli.status === 0, `fwin ${envArgs.join(' ')} 失败：${envCli.stdout}\n${envCli.stderr}`)
    const envJson = JSON.parse(envCli.stdout)
    const vars = Array.isArray(envJson?.data?.vars) ? envJson.data.vars : []
    const byName = Object.fromEntries(vars.map(item => [item.name, item.value]))
    assertCondition(
      String(byName.FW_HOST_SERVICE_URL || '').startsWith('http://127.0.0.1:')
        && byName.FW_HOST_SERVICE_TOKEN === '…'
        && !vars.some(item => String(item.name || '').startsWith('FW_HOST_CAPABILITY_')),
      `fwin ${envArgs.join(' ')} 应展示新平台服务变量且令牌完全打码无旧变量：${envCli.stdout}`,
    )
  }
  pass('fwin 0.3.0 retired cap/capability routes and masks service token completely', 'verified')

  // 启动受管消费方（普通 App 与 quick-bar），验证统一注入 FW_HOST_SERVICE_* 且无旧变量
  for (const appId of [
    'sim-consumer', 'quick-bar', 'sim-provider-a', 'sim-provider-starting',
    'sim-provider-noctrl', 'sim-provider-hang', 'sim-provider-errors',
    'sim-dup-sibling', 'sim-provider-keepalive', 'sim-path-switch', 'sim-service-switch',
  ]) {
    const startRes = await postHostAction(devConsolePortA, 'start', appId)
    assertCondition(startRes.status === 200 && startRes.body?.ok === true, `启动 ${appId} 失败：${JSON.stringify(startRes)}`)
  }

  const consumerA = await waitFor(
    () => (fs.existsSync(consumerStateA) ? JSON.parse(fs.readFileSync(consumerStateA, 'utf8')) : null),
    { description: 'Host A 模拟消费方就绪' },
  )
  const quickBarA = await waitFor(
    () => (fs.existsSync(quickBarStateA) ? JSON.parse(fs.readFileSync(quickBarStateA, 'utf8')) : null),
    { description: 'Host A 模拟 Quick Bar 就绪' },
  )
  for (const [label, info] of [['sim-consumer', consumerA], ['quick-bar', quickBarA]]) {
    assertCondition(info.hasServiceUrl && info.hasServiceToken, `${label} 未获得 FW_HOST_SERVICE_*`)
    assertCondition(!info.hasLegacyUrl && !info.hasLegacyToken, `${label} 不得获得旧 FW_HOST_CAPABILITY_*`)
  }
  assertCondition(consumerA.hostServiceUrl === quickBarA.hostServiceUrl, '同一宿主的受管应用应连接同一宿主服务地址')
  pass('unified env injection without Quick Bar special-case', consumerA.hostServiceUrl)

  // 等待健康提供方控制通道就绪（通过尝试一次 connect 确认，或短暂等待）
  let lastProbe = null
  try {
    await waitFor(async () => {
      const probe = await driveConsumer(consumerA.driverPort, {
        op: 'host-fetch',
        method: 'POST',
        path: '/services/connect',
        body: { appId: 'sim-provider-a', protocol: 'text-selection.actions', version: '1.0.0' },
      })
      lastProbe = probe
      return probe.status === 200
    }, { timeoutMs: 15_000, intervalMs: 150, description: 'sim-provider-a 控制通道就绪' })
  } catch (error) {
    throw new VerificationError(`${error.message}（最近探测结果：${JSON.stringify(lastProbe)}）`)
  }

  // 确认其他就绪型提供方也完成 control-ready（无轮询等待发生在宿主侧）
  await waitFor(async () => {
    const rErr = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-provider-errors', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    const rDup = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-dup-sibling', protocol: 'text-selection.actions', version: '2.0.0' },
    })
    return rErr.status === 503 && rErr.json?.error?.code === 'FW_APP_SERVICE_NOT_READY' && rDup.status === 200
  }, { timeoutMs: 15_000, intervalMs: 150, description: '其余就绪提供方启动完成' })

  // 验证保留的宿主快捷命令实时查询经新版 app_host_shortcuts 正常工作
  const liveShortcutCli = runFwDev(fwDevBinary, devConsolePortA, ['app', 'shortcut', 'list', 'sim-provider-a', '--live', '--json'])
  assertCondition(
    liveShortcutCli.status === 0,
    `fwin app shortcut list --live 失败：status=${liveShortcutCli.status} out=${liveShortcutCli.stdout} err=${liveShortcutCli.stderr}`,
  )
  const liveShortcutJson = JSON.parse(liveShortcutCli.stdout)
  assertCondition(
    Array.isArray(liveShortcutJson?.data?.live)
      && liveShortcutJson.data.live.some(item => item.id === 'open' && item.title === '实时快捷入口-default'),
    `fwin app shortcut list --live 应返回新版实时快捷命令：${liveShortcutCli.stdout}`,
  )
  pass('fwin app shortcut list --live works via app_host_shortcuts', 'verified')

  // -------- A01 + A02 + A03：静态发现、错误隔离、按需图标、旧路由退场 --------
  const statsBeforeDiscover = fs.existsSync(providerAStats) ? JSON.parse(fs.readFileSync(providerAStats, 'utf8')).length : 0
  const discDefault = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'GET',
    path: '/services?protocol=text-selection.actions',
  })
  assertCondition(discDefault.status === 200, `A01 发现失败：${JSON.stringify(discDefault)}`)
  const statsAfterDiscover = fs.existsSync(providerAStats) ? JSON.parse(fs.readFileSync(providerAStats, 'utf8')).length : 0
  assertCondition(statsAfterDiscover === statsBeforeDiscover, 'A01 发现期间不得触碰提供方控制通道')

  const providers = discDefault.json.providers
  const byId = Object.fromEntries(providers.map(p => [p.appId, p]))
  assertCondition(byId['sim-provider-a'] && JSON.stringify(byId['sim-provider-a'].versions) === JSON.stringify(['1.0.0', '2.0.0']), 'A03 多版本分组不符')
  assertCondition(byId['sim-provider-stopped'] && JSON.stringify(byId['sim-provider-stopped'].versions) === JSON.stringify(['1.0.0']), 'A01 未启动提供方应被静态发现')
  assertCondition(byId['sim-dup-sibling'] && JSON.stringify(byId['sim-dup-sibling'].versions) === JSON.stringify(['2.0.0']), 'A02 重复项应被全部隔离，合法兄弟项 2.0.0 应保留')
  assertCondition(!byId['sim-corrupt-file'] && !byId['sim-empty-decl'] && !byId['sim-shortcut-only'], 'A01/A02 无服务或损坏应用不得生成提供方记录')
  assertCondition(providers.every(p => !('icon' in p) && !('path' in p)), 'A01 默认发现不得返回图标或路径')

  const errors = discDefault.json.errors
  assertCondition(
    errors.some(e => e.appId === 'sim-corrupt-file' && e.code === 'FW_HOST_INVALID_DECLARATION' && !('index' in e)),
    `A02 缺少损坏文件错误：${JSON.stringify(errors)}`,
  )
  assertCondition(
    errors.some(e => e.appId === 'sim-dup-sibling' && e.code === 'FW_HOST_DUPLICATE_SERVICE' && e.index === 0)
      && errors.some(e => e.appId === 'sim-dup-sibling' && e.code === 'FW_HOST_DUPLICATE_SERVICE' && e.index === 2)
      && errors.some(e => e.appId === 'sim-dup-sibling' && e.code === 'FW_HOST_INVALID_DECLARATION' && e.index === 1),
    `A02 缺少单项/重复项精确定位错误：${JSON.stringify(errors)}`,
  )

  // includeIcon=true：有图标返回 data:image/，无图标省略字段但保留提供方
  const discIcon = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'GET',
    path: '/services?protocol=text-selection.actions&includeIcon=true',
  })
  assertCondition(discIcon.status === 200, 'includeIcon=true 失败')
  const iconById = Object.fromEntries(discIcon.json.providers.map(p => [p.appId, p]))
  assertCondition(String(iconById['sim-provider-a']?.icon || '').startsWith('data:image/svg+xml;base64,'), 'A01 按需图标应返回 data:image/ URL')
  assertCondition(!('icon' in iconById['sim-provider-stopped']), 'A01 缺失图标应省略 icon 字段并保留服务')

  // 无匹配协议返回成功空集
  const discEmpty = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'GET',
    path: '/services?protocol=nonexistent.domain',
  })
  assertCondition(discEmpty.status === 200 && discEmpty.json.providers.length === 0, 'A01 无匹配应返回成功空集')

  // 旧路由彻底退场 & 凭据校验
  const badAuth = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'GET',
    path: '/services?protocol=text-selection.actions',
    overrideToken: 'bad-token',
  })
  assertCondition(badAuth.status === 401 && badAuth.json?.error?.code === 'FW_HOST_INVALID_SESSION', '非法凭据应返回 401 FW_HOST_INVALID_SESSION')
  for (const [method, oldPath] of [['GET', '/capabilities'], ['POST', '/capability/invoke'], ['POST', '/capability/query-options']]) {
    const oldRes = await driveConsumer(consumerA.driverPort, { op: 'host-fetch', method, path: oldPath })
    assertCondition(oldRes.status === 404 && oldRes.json?.error?.code === 'FW_HOST_INVALID_REQUEST', `旧路由 ${oldPath} 必须返回 404`)
  }
  pass('A01/A02/A03 discovery, error isolation, icons, and legacy retirement', `providers=${providers.length} errors=${errors.length}`)

  // -------- A03：缺失版本精确报错不替换 --------
  const missingVer = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'POST',
    path: '/services/connect',
    body: { appId: 'sim-provider-a', protocol: 'text-selection.actions', version: '3.0.0' },
  })
  assertCondition(missingVer.status === 404 && missingVer.json?.error?.code === 'FW_HOST_VERSION_NOT_DECLARED', `缺失版本应报 404 VERSION_NOT_DECLARED：${JSON.stringify(missingVer)}`)
  pass('A03 exact version matching', 'missing version rejected without fallback')

  // -------- A05：未启动 / 启动中 / 控制通道未就绪 / 3 秒超时与零重试 --------
  const rStopped = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'POST',
    path: '/services/connect',
    body: { appId: 'sim-provider-stopped', protocol: 'text-selection.actions', version: '1.0.0' },
  })
  assertCondition(rStopped.status === 503 && rStopped.json?.error?.code === 'FW_HOST_APP_NOT_RUNNING', `未启动应报 NOT_RUNNING：${JSON.stringify(rStopped)}`)
  const stoppedStatus = await postHostAction(devConsolePortA, 'status', 'sim-provider-stopped')
  assertCondition(stoppedStatus.body?.results?.[0]?.running === false, 'A05 连接失败不得隐式启动未运行应用')

  const rStarting = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'POST',
    path: '/services/connect',
    body: { appId: 'sim-provider-starting', protocol: 'text-selection.actions', version: '1.0.0' },
  })
  assertCondition(rStarting.status === 503 && rStarting.json?.error?.code === 'FW_HOST_APP_STARTING', `启动中应报 APP_STARTING：${JSON.stringify(rStarting)}`)

  await waitFor(async () => {
    const probe = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-provider-noctrl', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    return probe.status === 503 && probe.json?.error?.code === 'FW_HOST_SERVICE_NOT_READY'
  }, { timeoutMs: 8_000, intervalMs: 100, description: 'sim-provider-noctrl 进入控制通道未就绪态' })

  // 确保 hang 提供方控制通道已就绪后，精确测试 3 秒超时上限与请求次数 === 1
  await waitFor(async () => {
    const r = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-provider-hang', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    if (r.json?.error?.code === 'FW_HOST_APP_STARTING') return false
    assertCondition(r.status === 504 && r.json?.error?.code === 'FW_HOST_CONNECTION_TIMEOUT', `超时应报 504 CONNECTION_TIMEOUT：${JSON.stringify(r)}`)
    assertCondition(r.elapsedMs >= 2800 && r.elapsedMs <= 4500, `超时时长应在 3 秒附近：${r.elapsedMs}ms`)
    return true
  }, { timeoutMs: 15_000, intervalMs: 150, description: 'sim-provider-hang 3 秒超时验收' })
  const hangStats = JSON.parse(fs.readFileSync(providerHangStats, 'utf8'))
  assertCondition(hangStats.length === 1, `A05 超时不得自动重试，实际控制请求次数=${hangStats.length}`)
  pass('A05 status immediate feedback and 3s timeout cap (0 retries)', `hangRequests=${hangStats.length}`)

  // -------- A06：两种嵌套连接对象原样转交、FW_APP_/FW_HOST_ 区分与非法响应拦截 --------
  const connV1 = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'POST',
    path: '/services/connect',
    body: { appId: 'sim-provider-a', protocol: 'text-selection.actions', version: '1.0.0' },
  })
  assertCondition(connV1.status === 200 && connV1.json.connection?.auth?.token === bizMarker && connV1.json.connection?.capabilities?.[1] === 'slow', 'A06 Schema A 嵌套字段未原样保留')

  const connV2 = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'POST',
    path: '/services/connect',
    body: { appId: 'sim-provider-a', protocol: 'text-selection.actions', version: '2.0.0' },
  })
  assertCondition(
    connV2.status === 200
      && connV2.json.connection?.transport === 'http-v2'
      && connV2.json.connection?.nestedMeta?.flags?.[2] === null,
    'A06 Schema B 嵌套字段未原样保留',
  )

  for (const [ver, expStatus, expCode] of [
    ['1.0.0', 503, 'FW_APP_SERVICE_NOT_READY'],
    ['2.0.0', 502, 'FW_APP_CONNECTION_INFO_FAILED'],
    ['3.0.0', 502, 'FW_HOST_INVALID_RESPONSE'],
    ['4.0.0', 502, 'FW_HOST_INVALID_RESPONSE'],
  ]) {
    const r = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-provider-errors', protocol: 'text-selection.actions', version: ver },
    })
    assertCondition(r.status === expStatus && r.json?.error?.code === expCode, `A06 ver=${ver} 预期 ${expStatus}/${expCode}，实际 ${JSON.stringify(r)}`)
  }
  pass('A06 transparent forwarding & error attribution', '2 nested schemas + FW_APP/FW_HOST checks passed')

  // -------- A07：直连复用、>3s 长业务调用、普通业务错不驱逐、重启后被动失效重取 --------
  const cachedConn = connV1.json.connection
  const statsBeforeReuse = JSON.parse(fs.readFileSync(providerAStats, 'utf8')).filter(s => s.kind === 'getServiceConnection').length
  const biz1 = await driveConsumer(consumerA.driverPort, {
    op: 'direct-call',
    url: `${cachedConn.baseUrl}/business/add`,
    bearer: cachedConn.auth.token,
    body: { text: 'hello-direct-1' },
  })
  assertCondition(biz1.status === 200 && biz1.json.saved === 'hello-direct-1', 'A07 首次直连失败')

  // 普通业务错误不清除有效连接，后续复用同一连接仍成功且不重新索取连接
  const bizErr = await driveConsumer(consumerA.driverPort, {
    op: 'direct-call',
    url: `${cachedConn.baseUrl}/business/bad-arg`,
    bearer: cachedConn.auth.token,
    body: {},
  })
  assertCondition(bizErr.status === 400 && bizErr.json.code === 'INVALID_ARGUMENT', 'A07 普通业务错误未直达')

  // >3 秒的直连业务请求成功，证明 3 秒上限只管取连接，不管业务本身
  const bizSlow = await driveConsumer(consumerA.driverPort, {
    op: 'direct-call',
    url: `${cachedConn.baseUrl}/business/slow`,
    bearer: cachedConn.auth.token,
    body: {},
  })
  assertCondition(bizSlow.status === 200 && bizSlow.json.slow === true && bizSlow.elapsedMs >= 3400, `A07 慢业务直连失败：${JSON.stringify(bizSlow)}`)
  const statsAfterReuse = JSON.parse(fs.readFileSync(providerAStats, 'utf8')).filter(s => s.kind === 'getServiceConnection').length
  assertCondition(statsAfterReuse === statsBeforeReuse, 'A07 有效期内复用缓存不得重复索取连接')

  // 重启提供方 -> 旧连接失效 -> 被动重取新连接并成功调用
  const oldPid = cachedConn.pid
  const restartRes = await postHostAction(devConsolePortA, 'restart', 'sim-provider-a')
  assertCondition(restartRes.status === 200 && restartRes.body?.ok === true, 'A07 重启提供方失败')
  const staleCall = await driveConsumer(consumerA.driverPort, {
    op: 'direct-call',
    url: `${cachedConn.baseUrl}/business/add`,
    bearer: cachedConn.auth.token,
    body: { text: 'should-fail' },
  })
  assertCondition(staleCall.error, 'A07 提供方重启后旧业务端口应失效')

  const refreshedConn = await waitFor(async () => {
    const r = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-provider-a', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    return r.status === 200 ? r.json.connection : null
  }, { timeoutMs: 10_000, intervalMs: 150, description: '提供方重启后重新获取连接' })
  assertCondition(refreshedConn.pid !== oldPid && refreshedConn.baseUrl !== cachedConn.baseUrl, 'A07 重启后应返回新实例连接信息')
  const bizAfterRestart = await driveConsumer(consumerA.driverPort, {
    op: 'direct-call',
    url: `${refreshedConn.baseUrl}/business/add`,
    bearer: refreshedConn.auth.token,
    body: { text: 'after-restart' },
  })
  assertCondition(bizAfterRestart.status === 200 && bizAfterRestart.json.saved === 'after-restart', 'A07 重连后直连业务失败')
  pass('A07 session reuse, >3s business call, and restart invalidation', `oldPid=${oldPid} newPid=${refreshedConn.pid}`)

  // -------- A04：声明随磁盘文件更新立即反映（含撤下末项） --------
  const capPathA = path.join(providerA.packageDir, 'fw-capabilities.json')
  const origCapA = fs.readFileSync(capPathA, 'utf8')
  fs.writeFileSync(capPathA, JSON.stringify({ schemaVersion: '1.0.0', services: [] }), 'utf8')
  const discAfterWithdraw = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'GET',
    path: '/services?protocol=text-selection.actions',
  })
  assertCondition(!discAfterWithdraw.json.providers.some(p => p.appId === 'sim-provider-a'), 'A04 撤下末项后不得有残留服务')
  const connAfterWithdraw = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'POST',
    path: '/services/connect',
    body: { appId: 'sim-provider-a', protocol: 'text-selection.actions', version: '1.0.0' },
  })
  assertCondition(connAfterWithdraw.status === 404 && connAfterWithdraw.json?.error?.code === 'FW_HOST_SERVICE_NOT_DECLARED', 'A04 撤下末项后连接应报 SERVICE_NOT_DECLARED')
  fs.writeFileSync(capPathA, origCapA, 'utf8')
  pass('A04 live declaration update & withdrawal reflected immediately', 'verified')

  // -------- 回归 1：HTTP 完整响应但对端延迟关闭（Content-Length 与 chunked+trailer） --------
  const kaCl = await waitFor(async () => {
    const r = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-provider-keepalive', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    return r.json?.error?.code === 'FW_HOST_APP_STARTING' ? null : r
  }, { timeoutMs: 10_000, intervalMs: 150, description: 'sim-provider-keepalive 控制通道就绪' })
  assertCondition(
    kaCl.status === 200 && kaCl.json?.connection?.mode === 'content-length-keepalive' && kaCl.elapsedMs < 1500,
    `Content-Length 延迟关闭响应应立即完成且不得误超时：${JSON.stringify(kaCl)}`,
  )

  const kaChunked = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'POST',
    path: '/services/connect',
    body: { appId: 'sim-provider-keepalive', protocol: 'text-selection.actions', version: '2.0.0' },
  })
  assertCondition(
    kaChunked.status === 200 && kaChunked.json?.connection?.mode === 'chunked-keepalive' && kaChunked.elapsedMs < 1500,
    `Chunked+trailer 延迟关闭响应应立即完成且不得误超时：${JSON.stringify(kaChunked)}`,
  )
  pass('HTTP framing completes without waiting for peer close', `cl=${kaCl.elapsedMs}ms chunked=${kaChunked.elapsedMs}ms`)

  // -------- 回归 2：同 appId 旧程序运行中改注册路径到新程序，严禁向旧进程索取连接 --------
  const connV1BeforeSwitch = await waitFor(async () => {
    const r = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-path-switch', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    return r.status === 200 ? r : null
  }, { timeoutMs: 10_000, intervalMs: 150, description: 'sim-path-switch V1 就绪并可连接' })
  assertCondition(connV1BeforeSwitch.json?.connection?.variant === 'v1', `切换前应命中 V1：${JSON.stringify(connV1BeforeSwitch)}`)
  const v1CallsBeforeSwitch = JSON.parse(fs.readFileSync(pathSwitchV1Stats, 'utf8')).length

  // 在 V1 仍在运行的状态下，将同一 appId 改注册为 V2 路径
  const reRegV2 = runFwDev(fwDevBinary, devConsolePortA, ['register', pathSwitchV2.exePath])
  assertCondition(reRegV2.status === 0, `改注册 sim-path-switch 到 V2 失败：${reRegV2.stdout}\n${reRegV2.stderr}`)

  // 发现接口应立即看到 V2 的声明（1.0.0 + 2.0.0）
  const discAfterSwitch = await driveConsumer(consumerA.driverPort, {
    op: 'host-fetch',
    method: 'GET',
    path: '/services?protocol=text-selection.actions',
  })
  const switchedProvider = discAfterSwitch.json?.providers?.find(p => p.appId === 'sim-path-switch')
  assertCondition(
    switchedProvider && JSON.stringify(switchedProvider.versions) === JSON.stringify(['1.0.0', '2.0.0']),
    `改注册路径后发现应反映 V2 声明：${JSON.stringify(switchedProvider)}`,
  )

  // 连接 V2（无论 1.0.0 还是 2.0.0）必须报 503 FW_HOST_APP_NOT_RUNNING，且 V1 不得再收到任何控制请求
  for (const ver of ['1.0.0', '2.0.0']) {
    const connAfterSwitch = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-path-switch', protocol: 'text-selection.actions', version: ver },
    })
    assertCondition(
      connAfterSwitch.status === 503 && connAfterSwitch.json?.error?.code === 'FW_HOST_APP_NOT_RUNNING',
      `同 ID 旧程序运行中切换路径后，连接 ${ver} 必须报 503 APP_NOT_RUNNING：${JSON.stringify(connAfterSwitch)}`,
    )
  }
  const v1CallsAfterSwitch = JSON.parse(fs.readFileSync(pathSwitchV1Stats, 'utf8')).length
  assertCondition(
    v1CallsAfterSwitch === v1CallsBeforeSwitch,
    `切换路径后宿主不得向旧 V1 进程发控制请求：before=${v1CallsBeforeSwitch} after=${v1CallsAfterSwitch}`,
  )

  // 普通启动不得擅自关闭或强杀仍在运行的旧程序（即使旧程序明确拒绝关闭，也必须即时报冲突且零 close 调用）
  const v1Conn = connV1BeforeSwitch.json.connection
  const v1StatusBeforeStart = await postHostAction(devConsolePortA, 'status', 'sim-path-switch')
  const v1HostPid = v1StatusBeforeStart.body?.results?.[0]?.pid
  assertCondition(
    v1StatusBeforeStart.body?.results?.[0]?.running === true && Number.isInteger(v1HostPid),
    `切换前宿主应追踪到 V1 受管进程：${JSON.stringify(v1StatusBeforeStart)}`,
  )
  const startConflictStarted = Date.now()
  const startConflict = await postHostAction(devConsolePortA, 'start', 'sim-path-switch')
  const startConflictElapsed = Date.now() - startConflictStarted
  const startConflictResult = startConflict.body?.results?.[0]
  assertCondition(
    startConflict.status === 200
      && startConflictResult?.state === 'failed'
      && String(startConflictResult?.message || '').includes('不一致')
      && String(startConflictResult?.message || '').includes('停止或重启'),
    `路径不一致时普通启动必须明确反馈冲突，实际：${JSON.stringify(startConflict)}`,
  )
  assertCondition(
    startConflictElapsed < 1000,
    `普通启动遇路径冲突应即时返回，不得等待关闭超时：${startConflictElapsed}ms`,
  )
  const v1StatsAfterStart = JSON.parse(fs.readFileSync(pathSwitchV1Stats, 'utf8'))
  assertCondition(
    v1StatsAfterStart.filter(s => s.kind === 'close').length === 0,
    `普通启动绝不得向旧进程发送 close 指令：${JSON.stringify(v1StatsAfterStart)}`,
  )
  const v1StatusAfterStart = await postHostAction(devConsolePortA, 'status', 'sim-path-switch')
  assertCondition(
    v1StatusAfterStart.body?.results?.[0]?.running === true
      && v1StatusAfterStart.body?.results?.[0]?.pid === v1HostPid,
    `普通启动遇冲突后旧进程必须继续存活：${JSON.stringify(v1StatusAfterStart)}`,
  )
  const v1StillServing = await driveConsumer(consumerA.driverPort, {
    op: 'direct-call',
    url: `${v1Conn.baseUrl}/business/add`,
    bearer: v1Conn.auth.token,
    body: { text: 'v1-still-alive' },
  })
  assertCondition(
    v1StillServing.status === 200 && v1StillServing.json?.pid === v1Conn.pid,
    `普通启动遇冲突后旧进程业务端口应仍可响应：${JSON.stringify(v1StillServing)}`,
  )

  // 路径不一致时通过 fwin 实时查询快捷命令（即使带 --wake）同样必须拒绝冲突且不得关闭旧进程
  const liveShortcutConflict = runFwDev(fwDevBinary, devConsolePortA, ['app', 'shortcut', 'list', 'sim-path-switch', '--live', '--wake', '--json'])
  assertCondition(
    liveShortcutConflict.status !== 0 && (liveShortcutConflict.stdout + liveShortcutConflict.stderr).includes('不一致'),
    `路径冲突时 fwin app shortcut list --live --wake 必须拒绝冲突：${liveShortcutConflict.stdout}\n${liveShortcutConflict.stderr}`,
  )
  const v1StatsAfterShortcutLive = JSON.parse(fs.readFileSync(pathSwitchV1Stats, 'utf8'))
  assertCondition(
    v1StatsAfterShortcutLive.filter(s => s.kind === 'close').length === 0,
    `快捷命令实时查询遇冲突绝不得关闭旧进程：${JSON.stringify(v1StatsAfterShortcutLive)}`,
  )

  // 新注册应用默认空快捷图标（任务 203 语义保留）；显式通过 fwin 登记快捷入口后再验证真实主页双入口点击提示
  const beforeShortcutSet = runFwDev(fwDevBinary, devConsolePortA, ['app', 'shortcut', 'list', 'sim-path-switch', '--json'])
  assertCondition(beforeShortcutSet.status === 0, `读取 sim-path-switch 快捷命令失败：${beforeShortcutSet.stdout}`)
  const beforeShortcutJson = JSON.parse(beforeShortcutSet.stdout)
  assertCondition(
    Array.isArray(beforeShortcutJson?.data?.registered) && beforeShortcutJson.data.registered.length === 0,
    `新应用注册默认应保持空快捷图标：${beforeShortcutSet.stdout}`,
  )
  const setShortcutRes = runFwDev(fwDevBinary, devConsolePortA, [
    'app', 'shortcut', 'set', 'sim-path-switch', '--id', 'open', '--title', '打开路径切换 V2', '--json',
  ])
  assertCondition(
    setShortcutRes.status === 0,
    `fwin app shortcut set 登记快捷入口失败：${setShortcutRes.stdout}\n${setShortcutRes.stderr}`,
  )

  // 真实宿主主页点击回归：点击普通桌面应用与点击快捷入口均须弹出冲突提示，且不得关闭旧进程
  const attachedMain = await findHostMainCdpConnection(cdpPortA)
  const mainCdp = attachedMain.connection
  const mainDiagnostics = collectDiagnostics(mainCdp)
  try {
    await waitForExpression(
      mainCdp,
      `!!document.querySelector('[data-plugin-id="app:sim-path-switch"]')
        && !!document.querySelector('[data-plugin-id="app-shortcut:sim-path-switch:open"]')`,
      { timeoutMs: 10_000, intervalMs: 100, description: '主页出现路径切换应用及其快捷入口' },
    )
    await installToastCapture(mainCdp)

    // 先点击快捷入口，确认快捷入口冲突提示可见
    await clearCapturedToasts(mainCdp)
    await clickHomeListItem(mainCdp, 'app-shortcut:sim-path-switch:open')
    const shortcutToast = await waitForCapturedToast(mainCdp, '主页点击快捷入口弹出路径冲突提示')
    assertCondition(
      shortcutToast.includes('不一致') && shortcutToast.includes('停止或重启'),
      `主页点击快捷入口提示文案不符：${shortcutToast}`,
    )

    // 等待前一条 toast 淡出后，再点击普通桌面应用卡片，必须同样弹出路径冲突提示
    await sleep(1100)
    await clearCapturedToasts(mainCdp)
    await clickHomeListItem(mainCdp, 'app:sim-path-switch')
    const appToast = await waitForCapturedToast(mainCdp, '主页点击普通桌面应用弹出路径冲突提示')
    assertCondition(
      appToast.includes('不一致') && appToast.includes('停止或重启'),
      `主页点击普通桌面应用提示文案不符：${appToast}`,
    )

    // 两次真实主页点击后旧进程仍未收到 close 且继续存活，页面无未捕获错误
    const v1StatsAfterUiClick = JSON.parse(fs.readFileSync(pathSwitchV1Stats, 'utf8'))
    assertCondition(
      v1StatsAfterUiClick.filter(s => s.kind === 'close').length === 0,
      `主页点击遇路径冲突后不得向旧进程发 close：${JSON.stringify(v1StatsAfterUiClick)}`,
    )
    const v1StatusAfterUiClick = await postHostAction(devConsolePortA, 'status', 'sim-path-switch')
    assertCondition(
      v1StatusAfterUiClick.body?.results?.[0]?.running === true
        && v1StatusAfterUiClick.body?.results?.[0]?.pid === v1HostPid,
      `主页点击遇冲突后旧进程必须继续存活：${JSON.stringify(v1StatusAfterUiClick)}`,
    )
    assertCondition(
      mainDiagnostics.pageErrors.length === 0 && mainDiagnostics.consoleErrors.length === 0,
      `主页点击回归出现前端异常：errors=${JSON.stringify(mainDiagnostics.consoleErrors)} pageErrors=${JSON.stringify(mainDiagnostics.pageErrors)}`,
    )
    pass('real home click shows conflict toast for both app and shortcut', 'verified via WebView2 CDP')
  } finally {
    mainDiagnostics.dispose()
    mainCdp.close()
  }

  // 显式执行 restart 保留原有语义（优雅关闭遭拒后按既定 2.5s 兜底强杀旧进程，再拉起新 V2）
  const restartToV2 = await postHostAction(devConsolePortA, 'restart', 'sim-path-switch')
  assertCondition(
    restartToV2.status === 200
      && restartToV2.body?.ok === true
      && restartToV2.body?.results?.[0]?.method === 'killed',
    `显式 restart 应保留旧程序拒关后的兜底强杀并切至新目标语义：${JSON.stringify(restartToV2)}`,
  )
  const v1StatsAfterRestart = JSON.parse(fs.readFileSync(pathSwitchV1Stats, 'utf8'))
  assertCondition(
    v1StatsAfterRestart.filter(s => s.kind === 'close').length === 1,
    `显式 restart 应先尝试优雅 close 一次：${JSON.stringify(v1StatsAfterRestart)}`,
  )
  const v1DeadAfterRestart = await driveConsumer(consumerA.driverPort, {
    op: 'direct-call',
    url: `${v1Conn.baseUrl}/business/add`,
    bearer: v1Conn.auth.token,
    body: { text: 'should-be-dead' },
  })
  assertCondition(v1DeadAfterRestart.error, '显式 restart 后旧 V1 进程应已结束')

  const connV2AfterRestart = await waitFor(async () => {
    const r = await driveConsumer(consumerA.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-path-switch', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    return r.status === 200 ? r : null
  }, { timeoutMs: 10_000, intervalMs: 150, description: 'sim-path-switch 显式 restart 后 V2 就绪并可连接' })
  assertCondition(
    connV2AfterRestart.json?.connection?.variant === 'v2'
      && connV2AfterRestart.json?.connection?.pid !== v1Conn.pid,
    `显式 restart 后应连接到 V2 进程：${JSON.stringify(connV2AfterRestart)}`,
  )

  // 显式 forceStop 后，再次普通 start 正常启动 V2
  const killV2 = await postHostAction(devConsolePortA, 'forceStop', 'sim-path-switch')
  assertCondition(
    killV2.status === 200 && killV2.body?.ok === true && killV2.body?.results?.[0]?.method === 'killed',
    `显式强制停止 V2 失败：${JSON.stringify(killV2)}`,
  )
  const startV2Clean = await postHostAction(devConsolePortA, 'start', 'sim-path-switch')
  assertCondition(startV2Clean.status === 200 && startV2Clean.body?.ok === true, `停止后普通启动 V2 失败：${JSON.stringify(startV2Clean)}`)
  pass('desktop path-conflict refusal & explicit stop/restart preserved', `v1Pid=${v1Conn.pid} v2Pid=${connV2AfterRestart.json.connection.pid}`)

  // -------- 回归 3：服务类应用同 appId 改注册路径，与桌面应用保持一致的冲突拒绝与显式停启语义 --------
  const svcV1Status = await waitFor(async () => {
    const st = await postHostAction(devConsolePortA, 'status', 'sim-service-switch')
    const item = st.body?.results?.[0]
    return item?.running === true && item?.phase === 'ready' ? item : null
  }, { timeoutMs: 10_000, intervalMs: 150, description: 'sim-service-switch V1 就绪' })
  const reRegSvcV2 = runFwDev(fwDevBinary, devConsolePortA, ['register', serviceSwitchV2.exePath])
  assertCondition(reRegSvcV2.status === 0, `改注册 sim-service-switch 到 V2 失败：${reRegSvcV2.stdout}\n${reRegSvcV2.stderr}`)

  const svcStartConflict = await postHostAction(devConsolePortA, 'start', 'sim-service-switch')
  const svcConflictItem = svcStartConflict.body?.results?.[0]
  assertCondition(
    svcStartConflict.status === 200
      && svcConflictItem?.state === 'failed'
      && String(svcConflictItem?.message || '').includes('不一致')
      && String(svcConflictItem?.message || '').includes('停止或重启'),
    `服务类应用路径不一致时普通启动必须明确反馈冲突：${JSON.stringify(svcStartConflict)}`,
  )
  const svcV1StillAlive = await postHostAction(devConsolePortA, 'status', 'sim-service-switch')
  assertCondition(
    svcV1StillAlive.body?.results?.[0]?.running === true
      && svcV1StillAlive.body?.results?.[0]?.pid === svcV1Status.pid,
    `服务类应用普通启动遇冲突时旧服务进程不得被结束：${JSON.stringify(svcV1StillAlive)}`,
  )

  const svcStop = await postHostAction(devConsolePortA, 'stop', 'sim-service-switch')
  assertCondition(
    svcStop.status === 200 && svcStop.body?.ok === true && svcStop.body?.results?.[0]?.method === 'terminated',
    `显式停止服务类应用失败：${JSON.stringify(svcStop)}`,
  )
  const svcStartV2 = await postHostAction(devConsolePortA, 'start', 'sim-service-switch')
  assertCondition(svcStartV2.status === 200 && svcStartV2.body?.ok === true, `停止后启动服务 V2 失败：${JSON.stringify(svcStartV2)}`)
  const svcV2Status = await waitFor(async () => {
    const st = await postHostAction(devConsolePortA, 'status', 'sim-service-switch')
    const item = st.body?.results?.[0]
    return item?.running === true && item?.phase === 'ready' ? item : null
  }, { timeoutMs: 10_000, intervalMs: 150, description: 'sim-service-switch V2 就绪' })
  assertCondition(svcV2Status.pid !== svcV1Status.pid, '停止后启动的服务 V2 应为新进程')

  const svcRestart = await postHostAction(devConsolePortA, 'restart', 'sim-service-switch')
  assertCondition(
    svcRestart.status === 200 && svcRestart.body?.ok === true && svcRestart.body?.results?.[0]?.method === 'terminated',
    `显式重启服务类应用失败：${JSON.stringify(svcRestart)}`,
  )
  const svcV2Restarted = await waitFor(async () => {
    const st = await postHostAction(devConsolePortA, 'status', 'sim-service-switch')
    const item = st.body?.results?.[0]
    return item?.running === true && item?.phase === 'ready' && item?.pid !== svcV2Status.pid ? item : null
  }, { timeoutMs: 10_000, intervalMs: 150, description: 'sim-service-switch 重启后新实例就绪' })
  pass('service-app path-conflict refusal & explicit stop/restart preserved', `v1Pid=${svcV1Status.pid} v2Pid=${svcV2Status.pid} restartedPid=${svcV2Restarted.pid}`)

  // -------- A08：双宿主多实例隔离 + 独立进程不接管 --------
  const hostBDir = path.join(tempDir, 'host-b-app')
  const hostBDataDir = path.join(tempDir, 'host-b-data')
  fs.mkdirSync(hostBDir, { recursive: true })
  fs.mkdirSync(hostBDataDir, { recursive: true })
  const devConsolePortB = await reserveLoopbackPort()
  const hostBExe = path.join(hostBDir, 'fast-window.exe')
  fs.copyFileSync(hostBinarySource, hostBExe)
  fs.writeFileSync(path.join(hostBDir, 'launch.local.json'), JSON.stringify({
    instance: `${leaseId}-host-b`,
    dataDir: hostBDataDir,
    devConsolePort: devConsolePortB,
  }, null, 2))

  let hostBStdout = ''
  let hostBStderr = ''
  const hostBProc = spawn(hostBExe, [], {
    cwd: hostBDir,
    env: { ...process.env, FAST_WINDOW_HOST_PROFILE: 'dev' },
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  })
  hostBProc.stdout.on('data', chunk => { hostBStdout += chunk.toString('utf8') })
  hostBProc.stderr.on('data', chunk => { hostBStderr += chunk.toString('utf8') })

  // 同时启动一个脱离任何宿主的独立提供方进程，确认宿主乙绝不借用它
  const standaloneStats = path.join(stateDir, 'standalone-stats.json')
  const standaloneApp = createSimApp(simRoot, runnerExe, {
    id: 'sim-standalone-runner',
    name: 'Standalone',
    scriptSource: providerAppScript({ mode: 'healthy', statsFile: standaloneStats }),
  })
  const standaloneProc = spawn(standaloneApp.exePath, [], {
    cwd: standaloneApp.packageDir,
    env: { ...process.env },
    stdio: 'ignore',
    windowsHide: true,
  })

  try {
    await waitFor(async () => {
      try {
        const res = await fetch(`http://127.0.0.1:${devConsolePortB}/health`)
        return res.ok
      } catch {
        return false
      }
    }, { timeoutMs: 25_000, intervalMs: 200, description: 'Host B Dev 控制台就绪' })

    const consumerStateB = path.join(stateDir, 'consumer-b.json')
    const consumerAppB = createSimApp(simRoot, runnerExe, {
      id: 'sim-consumer-b',
      name: 'Sim Consumer B',
      scriptSource: consumerAppScript(consumerStateB),
    })

    for (const exe of [consumerAppB.exePath, providerA.exePath]) {
      const reg = runFwDev(fwDevBinary, devConsolePortB, ['register', exe])
      assertCondition(reg.status === 0, `Host B 注册失败：${reg.stdout}\n${reg.stderr}`)
    }
    const startB = await postHostAction(devConsolePortB, 'start', 'sim-consumer-b')
    assertCondition(startB.status === 200 && startB.body?.ok === true, 'Host B 启动消费方失败')

    const consumerB = await waitFor(
      () => (fs.existsSync(consumerStateB) ? JSON.parse(fs.readFileSync(consumerStateB, 'utf8')) : null),
      { description: 'Host B 消费方就绪' },
    )
    assertCondition(consumerB.hostServiceUrl !== consumerA.hostServiceUrl, 'A08 双宿主服务地址必须互相独立')

    // Host B 静态发现自己注册的 sim-provider-a -> 成功；但申请连接 -> 503 FW_HOST_APP_NOT_RUNNING（绝不串用 Host A 或独立进程！）
    const discB = await driveConsumer(consumerB.driverPort, {
      op: 'host-fetch',
      method: 'GET',
      path: '/services?protocol=text-selection.actions',
    })
    assertCondition(discB.status === 200 && discB.json.providers.some(p => p.appId === 'sim-provider-a'), 'A08 Host B 应能静态发现自己注册的声明')

    const connB = await driveConsumer(consumerB.driverPort, {
      op: 'host-fetch',
      method: 'POST',
      path: '/services/connect',
      body: { appId: 'sim-provider-a', protocol: 'text-selection.actions', version: '1.0.0' },
    })
    assertCondition(
      connB.status === 503 && connB.json?.error?.code === 'FW_HOST_APP_NOT_RUNNING',
      `A08 Host B 不得借用 Host A 或独立进程，必须报 APP_NOT_RUNNING：${JSON.stringify(connB)}`,
    )
    assertCondition(!fs.existsSync(standaloneStats), 'A08 独立进程不得收到任何宿主控制请求')
    pass('A08 dual-host isolation and standalone process non-interference', `hostA=${consumerA.hostServiceUrl} hostB=${consumerB.hostServiceUrl}`)

    // -------- A06：连接机密不落盘、不进宿主输出日志 --------
    assertCondition(!hostBStdout.includes('fw-host-service-'), 'A06 宿主 stdout 不得泄露平台会话凭据')
    assertCondition(!hostBStderr.includes(bizMarker) && !hostBStdout.includes(bizMarker), 'A06 宿主输出不得泄露业务连接凭据')
    for (const rootDir of [dataDirA, hostBDataDir]) {
      for (const file of collectFilesRecursive(rootDir)) {
        if (file.includes('webview2')) continue
        const stat = fs.statSync(file)
        if (stat.size > 2 * 1024 * 1024) continue
        const text = fs.readFileSync(file, 'utf8')
        assertCondition(!text.includes(bizMarker), `A06 连接机密不得落盘：${file}`)
        assertCondition(!text.includes('fw-host-service-'), `A06 会话凭据不得落盘：${file}`)
      }
    }
    pass('A06 zero secret persistence and zero stdout token leakage', 'verified')
  } finally {
    killTree(standaloneProc.pid)
    killTree(hostBProc.pid)
    await waitForPortClosed(devConsolePortB, { timeoutMs: 10_000 })
  }

  // 强制清理 Host A 受管模拟应用
  await postHostAction(devConsolePortA, 'forceStop', '--all')

  const report = {
    leaseId,
    ok: true,
    durationMs: Date.now() - startedAt,
    verified: ['A01', 'A02', 'A03', 'A04', 'A05', 'A06', 'A07', 'A08', 'legacy-retirement', 'http-framing-keepalive', 'process-path-consistency'],
    finishedAt: new Date().toISOString(),
  }
  const evidencePath = writeEvidence(evidenceDir, 'service-discovery-report.json', report)
  if (evidencePath) pass('evidence written', evidencePath)
  if (resultFile) {
    writeRunResult(resultFile, {
      phase: 'finished',
      ok: true,
      leaseId,
      devConsolePort: devConsolePortA,
      dataDir: dataDirA,
      tempDir,
      durationMs: report.durationMs,
    })
  }
  console.log(`ALL PASS | verify-service-discovery | 内层耗时 ${formatDuration(startedAt)}`)
}

async function runOuter() {
  const startedAt = Date.now()
  const root = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(root)
  const skipBuild = process.argv.includes(SKIP_BUILD_FLAG)
  const binaries = ensureHostBinaries(root, { skipBuild })
  const before = captureGitStatus(root)
  const resultFile = createRunResultFile('fast-window-service-discovery')

  try {
    const result = runEucliInst(
      [
        'run', '--repo', root, '--manifest', MANIFEST_PATH,
        '--ttl', '600',
        '--var', `host_binary=${binaries.fastWindowExe}`,
        '--', process.execPath, SCRIPT_PATH, MANAGED_FLAG,
      ],
      {
        cwd: root,
        env: {
          ...process.env,
          [RESULT_ENV]: resultFile,
          [FW_DEV_BIN_ENV]: binaries.fwDevExe,
          [HOST_BIN_ENV]: binaries.fastWindowExe,
        },
        timeoutMs: 900_000,
      },
    )
    const inner = fs.existsSync(resultFile) ? readRunResult(resultFile) : null
    if (result.status !== 0 || !inner || inner.ok !== true) {
      throw new VerificationError(
        `verify-service-discovery 内层失败（exit=${result.status ?? 'null'}）${inner?.error ? `：${inner.error}` : ''}`,
      )
    }
    pass('eucli-inst run exit', '0')

    if (!(await waitForPortClosed(inner.devConsolePort, { timeoutMs: 15_000 }))) {
      throw new VerificationError(`租约回收后 Dev 控制台端口仍在监听：${inner.devConsolePort}`)
    }
    const ledger = assertLeaseReleased(inner.leaseId)
    pass('lease released', `leaseId=${inner.leaseId} otherActiveLeases=${ledger.remaining}`)

    const leftovers = processesMentioning(inner.tempDir)
    if (leftovers.length > 0) {
      throw new VerificationError(`租约目录仍有残留进程：${JSON.stringify(leftovers)}`)
    }
    const after = captureGitStatus(root)
    assertGitStatusUnchanged(before, after, '服务发现与直连实机验收')
    pass('source tree untouched', 'git status identical')
    console.log(`ALL PASS | verify-service-discovery | 总耗时 ${formatDuration(startedAt)}`)
  } finally {
    removeRunResult(resultFile)
  }
}

async function main() {
  const managed = process.argv.includes(MANAGED_FLAG)
  const startedAt = Date.now()
  if (managed) {
    await verifyInsideLease(startedAt)
    return
  }
  await runOuter()
}

main().catch(error => {
  fail('verify-service-discovery', error)
  process.exitCode = 1
})
