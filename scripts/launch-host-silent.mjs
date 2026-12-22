#!/usr/bin/env node
/**
 * 真实静默桌面宿主的隔离启动器。
 *
 * 支持 CLI 参数与环境变量（优先级 CLI > Env）：
 *   1. 把已编译好的 fast-window.exe 复制到隔离临时目录的 host-app/ 下，
 *      确保进程树绝不从源码仓路径启动；
 *   2. 通过命令行参数（--instance / --data-dir / --dev-console-port）直接钉死隔离边界；
 *   3. 以 FAST_WINDOW_HOST_PROFILE=dev 与 WebView2 远程调试端口静默启动宿主；
 *   4. 把宿主 PID 与端口写入 launch-info.json，供验证器核验进程树与数据落点；
 *   5. 跟随宿主生命周期常驻，收到终止信号时收掉自己拉起的子进程。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { spawn, spawnSync } from 'node:child_process'

class LauncherError extends Error {
  constructor(message) {
    super(message)
    this.name = 'LauncherError'
  }
}

function parseCliArgs(argv) {
  const out = {}
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i]
    const readVal = (flag) => {
      if (i + 1 >= argv.length) throw new LauncherError(`参数 ${flag} 缺少取值`)
      i += 1
      return argv[i]
    }
    if (token === '--host-binary') out.hostBinary = readVal('--host-binary')
    else if (token.startsWith('--host-binary=')) out.hostBinary = token.slice('--host-binary='.length)
    else if (token === '--instance') out.instance = readVal('--instance')
    else if (token.startsWith('--instance=')) out.instance = token.slice('--instance='.length)
    else if (token === '--data-dir') out.dataDir = readVal('--data-dir')
    else if (token.startsWith('--data-dir=')) out.dataDir = token.slice('--data-dir='.length)
    else if (token === '--temp-dir') out.tempDir = readVal('--temp-dir')
    else if (token.startsWith('--temp-dir=')) out.tempDir = token.slice('--temp-dir='.length)
    else if (token === '--cdp-port') out.cdpPort = readVal('--cdp-port')
    else if (token.startsWith('--cdp-port=')) out.cdpPort = token.slice('--cdp-port='.length)
    else if (token === '--dev-console-port') out.devConsolePort = readVal('--dev-console-port')
    else if (token.startsWith('--dev-console-port=')) out.devConsolePort = token.slice('--dev-console-port='.length)
    else throw new LauncherError(`未知参数：${token}`)
  }
  return out
}

function readRequired(cliVal, envName) {
  const value = cliVal !== undefined ? String(cliVal).trim() : String(process.env[envName] || '').trim()
  if (!value) throw new LauncherError(`缺少配置（CLI 或环境变量 ${envName}）`)
  return value
}

function readPort(cliVal, envName) {
  const raw = readRequired(cliVal, envName)
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1024 || port > 65535) {
    throw new LauncherError(`${envName} 不是合法端口：${raw}`)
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
  const cli = parseCliArgs(process.argv.slice(2))
  const sourceBinary = readRequired(cli.hostBinary, 'FAST_WINDOW_HOST_BINARY')
  if (!fs.existsSync(sourceBinary)) {
    throw new LauncherError(`宿主二进制不存在：${sourceBinary}`)
  }
  const instance = readRequired(cli.instance, 'FAST_WINDOW_INSTANCE')
  const dataDir = path.resolve(readRequired(cli.dataDir, 'FAST_WINDOW_HOST_LEASE_DATA_DIR'))
  const tempDir = path.resolve(readRequired(cli.tempDir, 'FAST_WINDOW_HOST_LEASE_TEMP_DIR'))
  const cdpPort = readPort(cli.cdpPort, 'FAST_WINDOW_HOST_CDP_PORT')
  const devConsolePort = readPort(cli.devConsolePort, 'FAST_WINDOW_HOST_DEV_CONSOLE_PORT')

  const appDir = path.join(tempDir, 'host-app')
  fs.mkdirSync(appDir, { recursive: true })
  fs.mkdirSync(dataDir, { recursive: true })

  const hostBinary = path.join(appDir, 'fast-window.exe')
  copyFile(sourceBinary, hostBinary)

  const launchInfoPath = path.join(appDir, 'launch-info.json')
  const poisonWebviewDir = path.join(tempDir, 'poison-webview2-env')
  const child = spawn(
    hostBinary,
    [
      '--instance',
      instance,
      '--data-dir',
      dataDir,
      '--dev-console-port',
      String(devConsolePort),
      '--cdp-port',
      String(cdpPort),
    ],
    {
      cwd: appDir,
      env: {
        ...process.env,
        FAST_WINDOW_HOST_PROFILE: 'dev',
        // 故意注入污染的 WEBVIEW2_USER_DATA_FOLDER，验证宿主会清除继承值并按窗口使用 dataDir/webview2。
        WEBVIEW2_USER_DATA_FOLDER: poisonWebviewDir,
      },
      stdio: 'inherit',
      windowsHide: true,
    },
  )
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
  const stop = (signal) => {
    if (stopping) return
    stopping = true
    console.log(`[launch-host-silent] ${signal} received, stopping host tree`)
    killTree(child.pid)
    setTimeout(() => process.exit(0), 500)
  }
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
    process.on(signal, () => stop(signal))
  }

  const exitCode = await new Promise((resolve) => {
    child.once('exit', (code, signal) => {
      if (!stopping) {
        console.error(`[launch-host-silent] host exited early code=${code ?? 'null'} signal=${signal ?? 'none'}`)
      }
      resolve(code ?? 1)
    })
    child.once('error', (error) => {
      console.error(`[launch-host-silent] host spawn failed: ${error.message}`)
      resolve(1)
    })
  })
  process.exit(exitCode === 0 && stopping ? 0 : exitCode)
}

main().catch((error) => {
  console.error(`[launch-host-silent] ${error?.stack || error?.message || error}`)
  process.exit(1)
})
