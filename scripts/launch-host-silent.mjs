#!/usr/bin/env node
/**
 * 真实静默桌面宿主的租约内启动器。
 *
 * 由 `launch/eucli-inst-host.toml` 作为受管进程拉起。职责范围：
 *   1. 把已编译好的 fast-window.exe 复制到租约临时目录的 host-app/ 下，
 *      确保进程树绝不从源码仓路径启动；
 *   2. 在同目录写 launch.local.json，把实例名、数据目录与 Dev 控制台端口钉死；
 *   3. 以 FAST_WINDOW_HOST_PROFILE=dev 与 WebView2 远程调试端口静默启动宿主；
 *   4. 把宿主 PID 与端口写入 launch-info.json，供租约内验证器核验进程树与数据落点；
 *   5. 跟随宿主生命周期常驻，收到终止信号时收掉自己拉起的子进程。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { spawn, spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const ROOT_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const LAUNCH_CONFIG_FILE = 'launch.local.json'
const LAUNCH_INFO_FILE = 'launch-info.json'

class LauncherError extends Error {
  constructor(message) {
    super(message)
    this.name = 'LauncherError'
  }
}

function requireEnv(name) {
  const value = String(process.env[name] || '').trim()
  if (!value) throw new LauncherError(`缺少环境变量 ${name}`)
  return value
}

function readPort(name) {
  const raw = requireEnv(name)
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1024 || port > 65535) {
    throw new LauncherError(`${name} 不是合法端口：${raw}`)
  }
  return port
}

function writeJson(filePath, value) {
  fs.writeFileSync(filePath, `${JSON.stringify(value, null, 2)}\n`, 'utf8')
}

function copyFile(source, target) {
  fs.mkdirSync(path.dirname(target), { recursive: true })
  fs.copyFileSync(source, target)
}

function killTree(pid) {
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { windowsHide: true })
    return
  }
  try {
    process.kill(pid, 'SIGTERM')
  } catch {
    // 进程已经退出时无需再次终止
  }
}

async function main() {
  const sourceBinary = requireEnv('FAST_WINDOW_HOST_BINARY')
  if (!fs.existsSync(sourceBinary)) {
    throw new LauncherError(`宿主二进制不存在：${sourceBinary}`)
  }
  const instance = requireEnv('FAST_WINDOW_INSTANCE')
  const dataDir = path.resolve(requireEnv('FAST_WINDOW_HOST_LEASE_DATA_DIR'))
  const tempDir = path.resolve(requireEnv('FAST_WINDOW_HOST_LEASE_TEMP_DIR'))
  const cdpPort = readPort('FAST_WINDOW_HOST_CDP_PORT')
  const devConsolePort = readPort('FAST_WINDOW_HOST_DEV_CONSOLE_PORT')

  const appDir = path.join(tempDir, 'host-app')
  fs.mkdirSync(appDir, { recursive: true })
  fs.mkdirSync(dataDir, { recursive: true })

  const hostBinary = path.join(appDir, 'fast-window.exe')
  copyFile(sourceBinary, hostBinary)
  writeJson(path.join(appDir, LAUNCH_CONFIG_FILE), {
    instance,
    dataDir,
    devConsolePort,
  })

  const launchInfoPath = path.join(tempDir, 'host-app', 'launch-info.json')
  const poisonWebviewDir = path.join(tempDir, 'poison-webview2-env')
  const child = spawn(hostBinary, [], {
    cwd: appDir,
    env: {
      ...process.env,
      FAST_WINDOW_HOST_PROFILE: 'dev',
      // 故意注入污染的 WEBVIEW2_USER_DATA_FOLDER，验证宿主会清除继承值并按窗口使用 dataDir/webview2。
      WEBVIEW2_USER_DATA_FOLDER: poisonWebviewDir,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${cdpPort}`,
    },
    stdio: 'inherit',
    windowsHide: true,
  })
  if (!child.pid) throw new LauncherError('启动宿主进程失败：未获得 PID')

  writeJson(launchInfoPath, {
    pid: child.pid,
    instance,
    binary: hostBinary,
    sourceBinary,
    dataDir,
    tempDir,
    poisonWebviewDir,
    cdpPort,
    devConsolePort,
    startedAt: new Date().toISOString(),
  })
  console.log(`[launch-host-silent] host pid=${child.pid} cdp=${cdpPort} devConsole=${devConsolePort}`)

  let stopping = false
  const stop = signal => {
    if (stopping) return
    stopping = true
    console.log(`[launch-host-silent] ${signal} received, stopping host tree`)
    killTree(child.pid)
    setTimeout(() => process.exit(0), 500)
  }
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
    process.on(signal, () => stop(signal))
  }

  const exitCode = await new Promise(resolve => {
    child.once('exit', (code, signal) => {
      if (!stopping) {
        console.error(`[launch-host-silent] host exited early code=${code ?? 'null'} signal=${signal ?? 'none'}`)
      }
      resolve(code ?? 1)
    })
    child.once('error', error => {
      console.error(`[launch-host-silent] host spawn failed: ${error.message}`)
      resolve(1)
    })
  })
  process.exit(exitCode === 0 && stopping ? 0 : exitCode)
}

main().catch(error => {
  console.error(`[launch-host-silent] ${error?.stack || error?.message || error}`)
  process.exit(1)
})
