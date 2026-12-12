import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'

import { hashTree, listTree } from '../lib/tree.mjs'
import { GENERATOR_ROOT, makeTempDir, runCli } from './helpers.mjs'

function generate(out, args) {
  const result = runCli(['generate', '--out', out, ...args])
  assert.equal(result.status, 0, `${result.stderr}\n${result.stdout}`)
  return result
}

test('同种子同批次：重建前后文件树字节级一致', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'stress', '--count', '12', '--seed', '20261212'])
  const first = hashTree(out)
  const firstPaths = listTree(out)

  generate(out, ['--preset', 'stress', '--count', '12', '--seed', '20261212', '--reset'])
  const second = hashTree(out)

  assert.equal(second, first)
  assert.deepEqual(listTree(out), firstPaths)
})

test('不同种子：内容必须变化', (t) => {
  const root = makeTempDir(t)
  const first = path.join(root, 'seed-a')
  const second = path.join(root, 'seed-b')
  generate(first, ['--preset', 'stress', '--count', '8', '--seed', '1'])
  generate(second, ['--preset', 'stress', '--count', '8', '--seed', '2'])

  const firstRecords = JSON.parse(fs.readFileSync(path.join(first, 'data', '__app', 'storage', 'registeredApps.json'), 'utf8'))
  const secondRecords = JSON.parse(fs.readFileSync(path.join(second, 'data', '__app', 'storage', 'registeredApps.json'), 'utf8'))
  assert.notDeepEqual(
    firstRecords.map(record => record.name),
    secondRecords.map(record => record.name),
  )
})

test('同种子追加序列：同路径重复执行结果一致', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'showcase'])
  generate(out, ['--preset', 'stress', '--count', '5', '--seed', '42', '--append'])
  const first = hashTree(out)

  generate(out, ['--preset', 'showcase', '--reset'])
  generate(out, ['--preset', 'stress', '--count', '5', '--seed', '42', '--append'])
  const second = hashTree(out)
  assert.equal(second, first)
})

test('零依赖：生成器源码只导入 node 内置模块与相对模块', () => {
  const files = listTree(GENERATOR_ROOT).filter(relative => relative.endsWith('.mjs'))
  assert.ok(files.some(relative => relative === 'cli.mjs'))
  const importPattern = /(?:^|\n)\s*(?:import|export)\s[^'"]*?from\s+['"]([^'"]+)['"]/g
  for (const relative of files) {
    const text = fs.readFileSync(path.join(GENERATOR_ROOT, relative), 'utf8')
    for (const match of text.matchAll(importPattern)) {
      const specifier = match[1]
      assert.ok(
        specifier.startsWith('node:') || specifier.startsWith('./') || specifier.startsWith('../'),
        `${relative} 引入了第三方依赖：${specifier}`,
      )
    }
  }
})
