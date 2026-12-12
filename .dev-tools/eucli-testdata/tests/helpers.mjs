/** 测试专用夹具：临时目录、CLI 调用与 JSON 读取。 */
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

export const TEST_DIR = path.dirname(fileURLToPath(import.meta.url))
export const GENERATOR_ROOT = path.resolve(TEST_DIR, '..')
export const CLI_PATH = path.join(GENERATOR_ROOT, 'cli.mjs')

export function makeTempDir(t, prefix = 'fw-eucli-testdata-') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}

export function runCli(args, { cwd } = {}) {
  const result = spawnSync(process.execPath, [CLI_PATH, ...args], {
    cwd: cwd ?? GENERATOR_ROOT,
    encoding: 'utf8',
    windowsHide: true,
  })
  if (result.error) throw result.error
  return { status: result.status, stdout: result.stdout, stderr: result.stderr }
}

export function readJson(filePath) {
  return JSON.parse(fs.readFileSync(filePath, 'utf8'))
}

export function exists(target) {
  return fs.existsSync(target)
}

export function registryPath(outputDir) {
  return path.join(outputDir, 'data', '__app', 'storage', 'registeredApps.json')
}

export function appJsonPath(outputDir) {
  return path.join(outputDir, 'data', '__app', 'app.json')
}

export function markerPath(outputDir) {
  return path.join(outputDir, '.eucli-testdata.json')
}
