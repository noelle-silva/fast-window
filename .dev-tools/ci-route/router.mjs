/**
 * 重型验证默认云端 CI 路由器（零第三方依赖 Node ESM）。
 *
 * 行为与参考样板（eucli-deep-wiki/.dev-tools/ci-route）保持一致：
 *   1. 防递归守卫：GITHUB_ACTIONS=true 或 CI=true 时立即拦截（退出码 2），提示改用 *-local；
 *   2. 绝不擅自推草稿：核验工作区零未提交改动，且本地 HEAD 与 origin/<branch> 完全一致（退出码 2）；
 *   3. 低频接管与结果复用：匹配当前 HEAD 提交的 ci.yml 运行记录，已完成直接复用，运行中按 --interval 30 接管，未入队自动触发 workflow_dispatch。
 */
import { spawn, spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'

export const DEFAULT_INITIAL_QUEUE_WAIT_MS = 3_000
export const DEFAULT_DISPATCH_POLL_STEP_MS = 5_000
export const DEFAULT_DISPATCH_TIMEOUT_MS = 45_000
export const DEFAULT_FAILED_LOG_MAX_LINES = 80
export const MIN_INTERVAL_SEC = 10
export const DEFAULT_INTERVAL_SEC = 30

export const HELP_TEXT = `ci-route：重型验证默认云端 CI 路由器

用法：
  node .dev-tools/ci-route/run.mjs [选项]

选项：
  -root, --root <dir>              仓库根目录路径（默认 "."）
  -action, --action <name>         顶层动作名（默认 "verify-all"）
  -local-action, --local-action <name>
                                   本机兜底动作名（默认 "<action>-local"）
  -workflow, --workflow <file>     GitHub Actions 工作流文件名（默认 "ci.yml"）
  -interval, --interval <sec>      gh run watch 轮询间隔秒数（默认 30，最小 10）
  -rerun, --rerun                  即使当前 HEAD 已有完成记录，也强制重新触发 workflow_dispatch
  -h, --help                       显示本帮助
`

function normalizeFlagToken(token) {
  if (token.startsWith('--')) return token.slice(2)
  if (token.startsWith('-')) return token.slice(1)
  return null
}

function parseIntervalValue(raw, flagName) {
  const trimmed = String(raw ?? '').trim()
  if (!/^-?\d+$/.test(trimmed)) {
    throw new Error(`参数 ${flagName} 必须是整数秒数：${raw}`)
  }
  const value = Number.parseInt(trimmed, 10)
  return value < MIN_INTERVAL_SEC ? MIN_INTERVAL_SEC : value
}

export function parseArgs(argv) {
  const options = {
    root: '.',
    action: 'verify-all',
    localAction: '',
    workflow: 'ci.yml',
    intervalSec: DEFAULT_INTERVAL_SEC,
    forceRerun: false,
    help: false,
  }

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i]
    const stripped = normalizeFlagToken(token)
    if (stripped === null || stripped === '') {
      throw new Error(`不接受位置参数：${token}`)
    }

    const eqIndex = stripped.indexOf('=')
    const name = eqIndex >= 0 ? stripped.slice(0, eqIndex) : stripped
    const inlineValue = eqIndex >= 0 ? stripped.slice(eqIndex + 1) : null

    const readValue = () => {
      if (inlineValue !== null) return inlineValue
      if (i + 1 >= argv.length) throw new Error(`参数 -${name} 缺少取值`)
      i += 1
      return argv[i]
    }

    if (name === 'h' || name === 'help') {
      options.help = true
    } else if (name === 'rerun') {
      if (inlineValue !== null) {
        const lower = inlineValue.trim().toLowerCase()
        if (lower === 'true' || lower === '1') options.forceRerun = true
        else if (lower === 'false' || lower === '0') options.forceRerun = false
        else throw new Error(`参数 -rerun 布尔值不合法：${inlineValue}`)
      } else {
        options.forceRerun = true
      }
    } else if (name === 'root') {
      options.root = readValue().trim() || '.'
    } else if (name === 'action') {
      options.action = readValue().trim()
    } else if (name === 'local-action') {
      options.localAction = readValue().trim()
    } else if (name === 'workflow') {
      options.workflow = readValue().trim()
    } else if (name === 'interval') {
      options.intervalSec = parseIntervalValue(readValue(), `-${name}`)
    } else {
      throw new Error(`未知参数：${token}`)
    }
  }

  if (!options.action) options.action = 'verify-all'
  if (!options.localAction) options.localAction = `${options.action}-local`
  if (!options.workflow) options.workflow = 'ci.yml'
  return options
}

export function shortSHA(sha) {
  const value = String(sha || '').trim()
  return value.length > 7 ? value.slice(0, 7) : value
}

export function parseLsRemoteSHA(stdout) {
  for (const rawLine of String(stdout || '').split(/\r?\n/)) {
    const fields = rawLine.trim().split(/\s+/).filter(Boolean)
    if (fields.length >= 1 && fields[0].length >= 7) {
      return fields[0]
    }
  }
  return ''
}

export function lookPathOnSystem(name, env = process.env, platform = process.platform) {
  const target = String(name || '').trim()
  if (!target) return null
  if (target.includes('/') || target.includes('\\')) {
    return fs.existsSync(target) ? target : null
  }
  const pathValue = env.PATH || env.Path || env.path || ''
  const dirs = pathValue.split(path.delimiter).filter(Boolean)
  const exts =
    platform === 'win32'
      ? (env.PATHEXT || '.COM;.EXE;.BAT;.CMD')
          .split(';')
          .map((ext) => ext.trim())
          .filter(Boolean)
      : ['']

  const hasExt = platform === 'win32' && path.extname(target) !== ''
  const suffixes = hasExt ? [''] : exts

  for (const dir of dirs) {
    for (const ext of suffixes) {
      const candidate = path.join(dir, `${target}${ext}`)
      try {
        if (fs.statSync(candidate).isFile()) return candidate
      } catch {
        // Ignore missing/unreadable candidate.
      }
    }
  }
  return null
}

export function createExecRunner() {
  return {
    capture(dir, name, args = []) {
      const result = spawnSync(name, args, {
        cwd: dir,
        encoding: 'utf8',
        windowsHide: true,
      })
      if (result.error) {
        return {
          stdout: String(result.stdout || ''),
          stderr: String(result.stderr || ''),
          exitCode: 1,
          error: result.error,
        }
      }
      return {
        stdout: String(result.stdout || ''),
        stderr: String(result.stderr || ''),
        exitCode: typeof result.status === 'number' ? result.status : 1,
        error: null,
      }
    },

    stream(dir, stdout, stderr, name, args = []) {
      return new Promise((resolve) => {
        let child
        try {
          child = spawn(name, args, {
            cwd: dir,
            stdio: ['ignore', 'pipe', 'pipe'],
            windowsHide: true,
          })
        } catch (error) {
          resolve({ exitCode: 1, error })
          return
        }
        child.stdout?.on('data', (chunk) => stdout.write(chunk))
        child.stderr?.on('data', (chunk) => stderr.write(chunk))
        child.once('error', (error) => resolve({ exitCode: 1, error }))
        child.once('close', (code) => {
          resolve({ exitCode: typeof code === 'number' ? code : 1, error: null })
        })
      })
    },

    lookPath(name) {
      return lookPathOnSystem(name)
    },
  }
}

function defaultWait(ms) {
  if (ms <= 0) return Promise.resolve()
  return new Promise((resolve) => setTimeout(resolve, ms))
}

export function createCiRouter({
  root = process.cwd(),
  stdout = process.stdout,
  stderr = process.stderr,
  runner = createExecRunner(),
  getenv = (key) => process.env[key] ?? '',
  wait = defaultWait,
  now = () => Date.now(),
  initialQueueWaitMs = DEFAULT_INITIAL_QUEUE_WAIT_MS,
  dispatchPollStepMs = DEFAULT_DISPATCH_POLL_STEP_MS,
  dispatchTimeoutMs = DEFAULT_DISPATCH_TIMEOUT_MS,
  failedLogMaxLines = DEFAULT_FAILED_LOG_MAX_LINES,
} = {}) {
  function writeOut(text) {
    stdout.write(text)
  }

  function writeErr(text) {
    stderr.write(text)
  }

  function isInsideCI() {
    const ghActions = String(getenv('GITHUB_ACTIONS') || '').trim().toLowerCase()
    const ci = String(getenv('CI') || '').trim().toLowerCase()
    return ghActions === 'true' || ci === 'true'
  }

  function verifyGitSynced(opts) {
    const statusRes = runner.capture(root, 'git', [
      '--no-optional-locks',
      'status',
      '--porcelain=v1',
      '--untracked-files=all',
    ])
    if (statusRes.error || statusRes.exitCode !== 0) {
      writeErr(
        `[ci-route] 读取 git status 失败：${statusRes.error?.message || ''} ${statusRes.stderr.trim()}\n`,
      )
      return { ok: false, exitCode: 2 }
    }
    if (statusRes.stdout.trim() !== '') {
      writeErr(
        `[ci-route] 拦截：当前工作区存在未提交改动，云端 CI 无法验证本地草稿代码。\n` +
          `下一步（二选一）：\n` +
          `  1. 推荐走云端 CI：提交并推送分支（git add -A && git commit -m "..." && git push），再重新运行 ${opts.action}\n` +
          `  2. 确需离线在本机运行：改用本机兜底动作 ${opts.localAction}\n`,
      )
      return { ok: false, exitCode: 2 }
    }

    const branchRes = runner.capture(root, 'git', ['symbolic-ref', '--short', '-q', 'HEAD'])
    const branch = branchRes.stdout.trim()
    if (branchRes.error || branchRes.exitCode !== 0 || !branch) {
      writeErr(
        `[ci-route] 拦截：当前处于游离 HEAD 状态，无法定位云端 CI 分支。\n` +
          `请切到命名分支并推送，或离线改用 ${opts.localAction}。\n`,
      )
      return { ok: false, exitCode: 2 }
    }

    const shaRes = runner.capture(root, 'git', ['rev-parse', 'HEAD'])
    const localSHA = shaRes.stdout.trim()
    if (shaRes.error || shaRes.exitCode !== 0 || !localSHA) {
      writeErr(
        `[ci-route] 读取本地 HEAD 提交哈希失败：${shaRes.error?.message || ''} ${shaRes.stderr.trim()}\n`,
      )
      return { ok: false, exitCode: 2 }
    }

    const remoteRes = runner.capture(root, 'git', [
      'ls-remote',
      '--heads',
      'origin',
      `refs/heads/${branch}`,
    ])
    if (remoteRes.error || remoteRes.exitCode !== 0) {
      writeErr(
        `[ci-route] 无法查询远端 origin/${branch}（网络不可用或未配置 origin）：${remoteRes.error?.message || ''} ${remoteRes.stderr.trim()}\n` +
          `若需离线在本机验证，请改用 ${opts.localAction}。\n`,
      )
      return { ok: false, exitCode: 2 }
    }

    const remoteSHA = parseLsRemoteSHA(remoteRes.stdout)
    if (!remoteSHA) {
      writeErr(
        `[ci-route] 拦截：分支 ${branch} 尚未推送到远端 origin。\n` +
          `请先执行：git push -u origin ${branch}\n` +
          `推送完成后重新运行 ${opts.action} 即可自动接管云端 CI；若确需离线本机运行，请改用 ${opts.localAction}。\n`,
      )
      return { ok: false, exitCode: 2 }
    }

    if (remoteSHA !== localSHA) {
      writeErr(
        `[ci-route] 拦截：本地 HEAD（${shortSHA(localSHA)}）与远端 origin/${branch}（${shortSHA(remoteSHA)}）不一致，存在未推送提交。\n` +
          `请先执行：git push origin ${branch}\n` +
          `推送完成后重新运行 ${opts.action} 即可自动接管云端 CI；若确需离线本机运行，请改用 ${opts.localAction}。\n`,
      )
      return { ok: false, exitCode: 2 }
    }

    return { ok: true, branch, localSHA, exitCode: 0 }
  }

  function findRunForSHA(workflow, branch, sha, excludeId = 0) {
    const res = runner.capture(root, 'gh', [
      'run',
      'list',
      '--workflow',
      workflow,
      '--branch',
      branch,
      '--limit',
      '10',
      '--json',
      'databaseId,headSha,status,conclusion,url,event',
    ])
    if (res.error) {
      return { error: res.error, found: false, run: null }
    }
    if (res.exitCode !== 0) {
      return {
        error: new Error(`gh run list 退出码 ${res.exitCode}：${res.stderr.trim()}`),
        found: false,
        run: null,
      }
    }
    let runs
    try {
      runs = JSON.parse(res.stdout)
    } catch (error) {
      return { error: new Error(`解析 gh run list 输出失败：${error.message}`), found: false, run: null }
    }
    if (!Array.isArray(runs)) {
      return { error: new Error('gh run list 输出不是 JSON 数组'), found: false, run: null }
    }
    for (const item of runs) {
      if (item?.headSha === sha && Number(item?.databaseId) !== Number(excludeId)) {
        return { error: null, found: true, run: item }
      }
    }
    return { error: null, found: false, run: null }
  }

  function printFailedLogTail(idStr) {
    const logRes = runner.capture(root, 'gh', ['run', 'view', idStr, '--log-failed'])
    if (logRes.error || logRes.exitCode !== 0) return
    const trimmed = logRes.stdout.replace(/\r\n/g, '\n').replace(/\n+$/, '')
    if (!trimmed) return
    const lines = trimmed.split('\n')
    const tail = lines.length > failedLogMaxLines ? lines.slice(lines.length - failedLogMaxLines) : lines
    writeErr(`${tail.join('\n')}\n`)
  }

  function reportCompleted(run) {
    const idStr = String(run.databaseId)
    const viewRes = runner.capture(root, 'gh', ['run', 'view', idStr])
    if (!viewRes.error && viewRes.exitCode === 0 && viewRes.stdout) {
      writeOut(viewRes.stdout)
    }
    if (run.conclusion === 'success') {
      writeOut(`[ci-route] 云端 CI 已通过！（Run #${idStr}：${run.url}）\n`)
      return 0
    }
    writeErr(`[ci-route] 云端 CI 未通过（conclusion=${run.conclusion || 'unknown'}，Run #${idStr}：${run.url}）\n`)
    printFailedLogTail(idStr)
    return 1
  }

  async function dispatchAndLocate(workflow, branch, sha, excludeId) {
    writeOut(`[ci-route] 未检测到当前提交的运行中 CI，正在手动触发 ${workflow}（分支 ${branch}）...\n`)
    const res = runner.capture(root, 'gh', ['workflow', 'run', workflow, '--ref', branch])
    if (res.error) {
      return { error: new Error(`触发 gh workflow run 失败：${res.error.message}`), run: null }
    }
    if (res.exitCode !== 0) {
      return {
        error: new Error(`gh workflow run 退出码 ${res.exitCode}：${res.stderr.trim()}`),
        run: null,
      }
    }

    const deadline = now() + dispatchTimeoutMs
    for (;;) {
      await wait(dispatchPollStepMs)
      const lookup = findRunForSHA(workflow, branch, sha, excludeId)
      if (lookup.error) return { error: lookup.error, run: null }
      if (lookup.found) return { error: null, run: lookup.run }
      if (now() > deadline) {
        return {
          error: new Error(
            `已触发 ${workflow}，但在 ${Math.round(dispatchTimeoutMs / 1000)}s 内未查到提交 ${shortSHA(sha)} 的新 CI 记录，请稍后运行 ci-status 查看`,
          ),
          run: null,
        }
      }
    }
  }

  async function watchRun(run, intervalSec) {
    const idStr = String(run.databaseId)
    writeOut(`[ci-route] 已接管云端 CI Run #${idStr}（每 ${intervalSec} 秒低频查询）：${run.url}\n`)
    const { exitCode, error } = await runner.stream(root, stdout, stderr, 'gh', [
      'run',
      'watch',
      idStr,
      '--interval',
      String(intervalSec),
      '--exit-status',
    ])
    if (error) {
      writeErr(`[ci-route] 跟踪云端 CI 失败：${error.message}\n`)
      return 1
    }
    if (exitCode === 0) {
      writeOut(`[ci-route] 云端 CI 全部通过！（Run #${idStr}：${run.url}）\n`)
      return 0
    }
    writeErr(`[ci-route] 云端 CI 失败（Run #${idStr}：${run.url}），以下为失败日志末尾：\n`)
    printFailedLogTail(idStr)
    return exitCode
  }

  return {
    async run(rawOpts = {}) {
      const action = String(rawOpts.action || 'verify-all').trim() || 'verify-all'
      const localAction = String(rawOpts.localAction || `${action}-local`).trim() || `${action}-local`
      const workflow = String(rawOpts.workflow || 'ci.yml').trim() || 'ci.yml'
      const intervalSec =
        Number.isInteger(rawOpts.intervalSec) && rawOpts.intervalSec >= MIN_INTERVAL_SEC
          ? rawOpts.intervalSec
          : DEFAULT_INTERVAL_SEC
      const forceRerun = Boolean(rawOpts.forceRerun)
      const opts = { action, localAction, workflow, intervalSec, forceRerun }

      if (isInsideCI()) {
        writeErr(
          `[ci-route] 拦截：检测到当前已处于云端 CI 环境（GITHUB_ACTIONS / CI），禁止在 CI 内部递归调用 ${opts.action}。\n` +
            `请改用本机动作 ${opts.localAction} 或直接调用底层原子。\n`,
        )
        return 2
      }

      const gitCheck = verifyGitSynced(opts)
      if (!gitCheck.ok) return gitCheck.exitCode

      if (!runner.lookPath('gh')) {
        writeErr(
          `[ci-route] 未找到 GitHub CLI（gh），无法对接云端 CI。\n` +
            `请安装并登录 gh，或离线改用本机兜底动作：${opts.localAction}\n`,
        )
        return 2
      }

      const { branch, localSHA } = gitCheck
      writeOut(
        `[ci-route] 动作 ${opts.action} 默认路由到云端 CI（分支=${branch}，提交=${shortSHA(localSHA)}，工作流=${opts.workflow}）\n`,
      )

      let lookup = findRunForSHA(opts.workflow, branch, localSHA, 0)
      if (lookup.error) {
        writeErr(`[ci-route] 查询云端 CI 记录失败：${lookup.error.message}\n`)
        return 1
      }

      if (!lookup.found && !opts.forceRerun) {
        await wait(initialQueueWaitMs)
        lookup = findRunForSHA(opts.workflow, branch, localSHA, 0)
        if (lookup.error) {
          writeErr(`[ci-route] 复查云端 CI 记录失败：${lookup.error.message}\n`)
          return 1
        }
      }

      if (lookup.found && lookup.run.status === 'completed' && !opts.forceRerun) {
        return reportCompleted(lookup.run)
      }

      let targetRun = lookup.run
      if (!lookup.found || opts.forceRerun) {
        const excludeId = lookup.found ? lookup.run.databaseId : 0
        const dispatched = await dispatchAndLocate(opts.workflow, branch, localSHA, excludeId)
        if (dispatched.error) {
          writeErr(`[ci-route] ${dispatched.error.message}\n`)
          return 1
        }
        targetRun = dispatched.run
      }

      return watchRun(targetRun, opts.intervalSec)
    },
  }
}
