import crypto from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { assertWorkspaceClean, captureWorkspaceSnapshot } from './git-guard.mjs'
import { canonicalPath } from './paths.mjs'
import { waitForPortClosed } from './ports.mjs'
import { spawnManagedProcess } from './process.mjs'
import { assertSentinelClean, buildIsolatedEnv, createSentinelHome } from './sentinel.mjs'

export function createSession(prefix, { repoRoot, forbiddenDirs } = {}) {
  const id = `${prefix}-${process.pid}-${Date.now().toString(36)}-${crypto.randomBytes(3).toString('hex')}`
  const baseTmp = canonicalPath(os.tmpdir())
  const rootDir = canonicalPath(path.join(baseTmp, id))
  const dataDir = path.join(rootDir, 'data')
  const tempDir = path.join(rootDir, 'temp')
  const logsDir = path.join(rootDir, 'logs')
  const evidenceDir = path.join(rootDir, 'evidence')

  for (const dir of [rootDir, dataDir, tempDir, logsDir, evidenceDir]) {
    fs.mkdirSync(dir, { recursive: true })
  }

  const sentinel = createSentinelHome(rootDir)
  const workspaceBefore = repoRoot ? captureWorkspaceSnapshot(repoRoot, { forbiddenDirs }) : null
  const trackedProcesses = []
  const trackedPorts = new Set()
  let closed = false

  return {
    id,
    rootDir,
    dataDir: canonicalPath(dataDir),
    tempDir: canonicalPath(tempDir),
    logsDir: canonicalPath(logsDir),
    evidenceDir: canonicalPath(evidenceDir),
    sentinel,
    workspaceBefore,

    trackPort(port) {
      if (Number.isInteger(port) && port > 0) trackedPorts.add(port)
      return port
    },

    isolatedEnv(
      extraEnv = {},
      { baseEnv = process.env, sentinelOverride = sentinel, preserveUserProfile = false } = {},
    ) {
      return buildIsolatedEnv(baseEnv, sentinelOverride, tempDir, extraEnv, { preserveUserProfile })
    },

    spawn(name, command, args, options = {}) {
      const logFile = options.logFile ?? path.join(logsDir, `${name}.log`)
      const proc = spawnManagedProcess(command, args, { ...options, logFile })
      trackedProcesses.push(proc)
      return proc
    },

    writeEvidenceJson(fileName, payload) {
      fs.mkdirSync(evidenceDir, { recursive: true })
      const filePath = path.join(evidenceDir, fileName)
      fs.writeFileSync(filePath, `${JSON.stringify(payload, null, 2)}\n`, 'utf8')
      return filePath
    },

    assertSentinelClean(label = prefix, options = {}) {
      assertSentinelClean(sentinel, label, options)
    },

    assertWorkspaceClean(label = prefix) {
      if (!workspaceBefore) return
      assertWorkspaceClean(workspaceBefore, workspaceBefore.repoRoot, label)
    },

    async stopAll() {
      for (let index = trackedProcesses.length - 1; index >= 0; index -= 1) {
        await trackedProcesses[index].stop()
      }
      trackedProcesses.length = 0
    },

    async assertTrackedPortsClosed({ timeoutMs = 15_000 } = {}) {
      for (const port of trackedPorts) {
        const closedOk = await waitForPortClosed(port, { timeoutMs })
        if (!closedOk) {
          throw new Error(`会话 ${id} 关闭后端口仍在监听：${port}`)
        }
      }
    },

    async close({ keepDir = false, verifyPorts = true } = {}) {
      if (closed) return
      closed = true
      await this.stopAll()
      if (verifyPorts) {
        await this.assertTrackedPortsClosed()
      }
      if (!keepDir) {
        fs.rmSync(rootDir, { recursive: true, force: true, maxRetries: 15, retryDelay: 200 })
      }
    },
  }
}
