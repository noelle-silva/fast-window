import fs from 'node:fs'
import path from 'node:path'

export const DEFAULT_SCHEMA_SUBDIR = path.join('src-tauri', 'gen', 'schemas')

function isJsonFileName(name) {
  return name.toLowerCase().endsWith('.json')
}

function errorText(error) {
  return error instanceof Error ? error.message : String(error)
}

export function snapshotSchemaDir(schemaDir) {
  const files = new Map()
  const existed = fs.existsSync(schemaDir)
  const genDir = path.dirname(schemaDir)
  const genExisted = fs.existsSync(genDir)
  if (!existed) {
    return { schemaDir, genDir, existed: false, genExisted, files }
  }
  for (const entry of fs.readdirSync(schemaDir, { withFileTypes: true })) {
    if (!entry.isFile() || !isJsonFileName(entry.name)) continue
    files.set(entry.name, fs.readFileSync(path.join(schemaDir, entry.name)))
  }
  return { schemaDir, genDir, existed: true, genExisted, files }
}

export function restoreSchemaDir(snapshot, { log } = {}) {
  const { schemaDir, genDir, existed, genExisted, files } = snapshot
  const failures = []
  const dirExists = fs.existsSync(schemaDir)

  if (!dirExists) {
    if (files.size === 0) return { restored: [], removed: [] }
    try {
      fs.mkdirSync(schemaDir, { recursive: true })
    } catch (error) {
      throw new Error(`重建受控 schema 目录失败（${schemaDir}）：${errorText(error)}`)
    }
  }

  const restored = []
  const removed = []

  for (const [name, originalBytes] of files) {
    const filePath = path.join(schemaDir, name)
    let currentBytes = null
    try {
      currentBytes = fs.readFileSync(filePath)
    } catch {
      currentBytes = null
    }
    if (currentBytes && currentBytes.equals(originalBytes)) continue
    try {
      fs.writeFileSync(filePath, originalBytes)
      restored.push(name)
      log?.(`已恢复受控 schema：${filePath}`)
    } catch (error) {
      failures.push(`恢复 ${name} 失败：${errorText(error)}`)
    }
  }

  for (const entry of fs.readdirSync(schemaDir, { withFileTypes: true })) {
    if (!entry.isFile() || !isJsonFileName(entry.name) || files.has(entry.name)) continue
    const filePath = path.join(schemaDir, entry.name)
    try {
      fs.rmSync(filePath, { force: true })
      removed.push(entry.name)
      log?.(`已删除构建新增的受控 schema：${filePath}`)
    } catch (error) {
      failures.push(`删除新增 schema ${entry.name} 失败：${errorText(error)}`)
    }
  }

  if (!existed && fs.existsSync(schemaDir) && fs.readdirSync(schemaDir).length === 0) {
    try {
      fs.rmdirSync(schemaDir)
    } catch (error) {
      failures.push(`清理空 schema 目录失败：${errorText(error)}`)
    }
  }

  if (!genExisted && genDir && fs.existsSync(genDir) && fs.readdirSync(genDir).length === 0) {
    try {
      fs.rmdirSync(genDir)
    } catch (error) {
      failures.push(`清理空 gen 目录失败：${errorText(error)}`)
    }
  }

  if (failures.length > 0) {
    throw new Error(`受控 schema 恢复失败：\n${failures.join('\n')}`)
  }
  return { restored, removed }
}

export async function withSchemaGuard(schemaDir, fn, { log } = {}) {
  const snapshot = snapshotSchemaDir(schemaDir)
  let runError = null
  let result
  try {
    result = await fn()
  } catch (error) {
    runError = error
  }

  let restoreError = null
  try {
    restoreSchemaDir(snapshot, { log })
  } catch (error) {
    restoreError = error
  }

  if (restoreError && runError) {
    throw new Error(`${errorText(runError)}\n${errorText(restoreError)}`)
  }
  if (restoreError) throw restoreError
  if (runError) throw runError
  return result
}
