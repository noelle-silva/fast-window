/**
 * 生成器契约自检：只通过 CLI 驱动 eucli-testdata，不导入其内部实现。
 *
 * 覆盖 list、4 预设、确定性、防重追加、标记重建与全部非法路径拒收；
 * 所有输出都落在租约临时目录内，绝不触碰源码树。
 */
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'

import { VerificationError, pass } from '../../lib/runtime.mjs'
import { generateJson, generatorRejected, generatorSuccess } from './generator-cli.mjs'
import { SHOWCASE_COUNT, hashTree } from './invariants.mjs'

export function verifyGeneratorContract(repoRoot, tempDir) {
  const root = path.join(tempDir, 'contract')
  fs.mkdirSync(root, { recursive: true })

  const catalog = JSON.parse(generatorSuccess(repoRoot, ['list', '--json'], 'list --json').stdout)
  if (catalog.topics?.length !== 5 || catalog.presets?.length !== 4) {
    throw new VerificationError(`生成器能力清单不符合预期：${JSON.stringify(catalog)}`)
  }
  const presetIds = catalog.presets.map(preset => preset.id)
  for (const preset of ['minimal', 'showcase', 'stress', 'faults']) {
    if (!presetIds.includes(preset)) {
      throw new VerificationError(`生成器缺少预设：${preset}`)
    }
  }

  const minimalDir = path.join(root, 'minimal')
  generateJson(repoRoot, ['generate', '--out', minimalDir, '--preset', 'minimal', '--json'], 'minimal 预设')
  if (!fs.existsSync(path.join(minimalDir, 'data', '__app', 'app.json'))) {
    throw new VerificationError('minimal 预设缺少 data/__app/app.json')
  }
  if (!fs.statSync(path.join(minimalDir, 'apps')).isDirectory()) {
    throw new VerificationError('minimal 预设缺少 apps/ 目录')
  }

  const showcaseDir = path.join(root, 'showcase')
  const showcaseSummary = generateJson(
    repoRoot,
    ['generate', '--out', showcaseDir, '--preset', 'showcase', '--json'],
    'showcase 预设',
  )
  if (showcaseSummary.appsAdded !== SHOWCASE_COUNT) {
    throw new VerificationError(`showcase 预设应用数量 ${showcaseSummary.appsAdded} != ${SHOWCASE_COUNT}`)
  }
  const showcaseRegistry = JSON.parse(
    fs.readFileSync(path.join(showcaseDir, 'data', '__app', 'storage', 'registeredApps.json'), 'utf8'),
  )
  const kinds = new Set()
  for (const record of showcaseRegistry) {
    if (!fs.existsSync(record.path)) {
      throw new VerificationError(`showcase 登记路径不存在：${record.path}`)
    }
    const manifest = JSON.parse(fs.readFileSync(path.join(path.dirname(record.path), 'fw-app.json'), 'utf8'))
    kinds.add(manifest.type)
  }
  if (!kinds.has('desktop-app') || !kinds.has('service-app')) {
    throw new VerificationError(`showcase 未覆盖两种应用形态：${[...kinds].join(',')}`)
  }

  const stressDir = path.join(root, 'stress')
  const stressSummary = generateJson(
    repoRoot,
    ['generate', '--out', stressDir, '--preset', 'stress', '--count', '8', '--json'],
    'stress 预设',
  )
  if (stressSummary.appsAdded !== 8) {
    throw new VerificationError(`stress 预设应用数量 ${stressSummary.appsAdded} != 8`)
  }

  const determinismDir = path.join(root, 'determinism')
  generateJson(
    repoRoot,
    ['generate', '--out', determinismDir, '--preset', 'stress', '--count', '6', '--seed', '20261212', '--json'],
    '确定性首次生成',
  )
  const firstHash = hashTree(determinismDir)
  generateJson(
    repoRoot,
    ['generate', '--out', determinismDir, '--preset', 'stress', '--count', '6', '--seed', '20261212', '--reset', '--json'],
    '确定性重建',
  )
  if (hashTree(determinismDir) !== firstHash) {
    throw new VerificationError('同种子同批次重建后文件树不一致，确定性被破坏')
  }

  const appendDir = path.join(root, 'append')
  generateJson(repoRoot, ['generate', '--out', appendDir, '--preset', 'minimal', '--json'], '追加基座')
  generateJson(
    repoRoot,
    ['generate', '--out', appendDir, '--preset', 'stress', '--count', '4', '--append', '--json'],
    '追加第一批',
  )
  const appendSecond = generateJson(
    repoRoot,
    ['generate', '--out', appendDir, '--preset', 'stress', '--count', '4', '--append', '--json'],
    '追加第二批',
  )
  if (appendSecond.appsAdded !== 4 || appendSecond.batch !== 3) {
    throw new VerificationError(`追加批次不符合预期：${JSON.stringify(appendSecond)}`)
  }
  const appendRegistry = JSON.parse(
    fs.readFileSync(path.join(appendDir, 'data', '__app', 'storage', 'registeredApps.json'), 'utf8'),
  )
  if (appendRegistry.length !== 8 || new Set(appendRegistry.map(record => record.id)).size !== 8) {
    throw new VerificationError(`追加出现重复登记记录：${appendRegistry.length} 条`)
  }

  const resetSummary = generateJson(
    repoRoot,
    ['generate', '--out', appendDir, '--preset', 'minimal', '--reset', '--json'],
    '标记校验后重建',
  )
  if (resetSummary.batch !== 1 || resetSummary.mode !== 'reset') {
    throw new VerificationError(`重建结果不符合预期：${JSON.stringify(resetSummary)}`)
  }

  const foreignDir = path.join(root, 'foreign')
  fs.mkdirSync(foreignDir, { recursive: true })
  fs.writeFileSync(path.join(foreignDir, 'keep.txt'), 'precious', 'utf8')
  generatorRejected(
    repoRoot,
    ['generate', '--out', foreignDir, '--preset', 'minimal', '--reset'],
    '陌生目录重建防线',
  )
  if (fs.readFileSync(path.join(foreignDir, 'keep.txt'), 'utf8') !== 'precious') {
    throw new VerificationError('陌生目录在 --reset 被拒后内容发生变化')
  }

  const invalidPaths = ['', repoRoot, path.join(repoRoot, '.dev-tools'), path.parse(repoRoot).root]
  const home = process.env.USERPROFILE || process.env.HOME
  if (home) invalidPaths.push(home)
  for (const name of ['APPDATA', 'LOCALAPPDATA']) {
    const value = process.env[name]
    if (value) invalidPaths.push(value)
  }
  for (const target of invalidPaths) {
    generatorRejected(
      repoRoot,
      ['generate', '--out', target, '--preset', 'minimal'],
      `非法路径 ${target || '(空)'}`,
    )
  }

  pass(
    'generator contract',
    `presets=4 topics=5 deterministic=yes appendBatch=3 invalidPaths=${invalidPaths.length}`,
  )
  return {
    presets: presetIds,
    topics: catalog.topics.map(topic => topic.id),
    determinismHash: firstHash,
    appendRecords: appendRegistry.length,
    rejectedPaths: invalidPaths.length,
  }
}
