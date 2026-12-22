import assert from 'node:assert/strict'
import test from 'node:test'
import { parseArgs } from '../run.mjs'

test('verify-isolation: parseArgs parses --skip-build and --help and rejects unknown args', () => {
  assert.deepEqual(parseArgs([]), { skipBuild: false, help: false })
  assert.deepEqual(parseArgs(['--skip-build']), { skipBuild: true, help: false })
  assert.deepEqual(parseArgs(['-h']), { skipBuild: false, help: true })
  assert.throws(() => parseArgs(['--bogus']), /未知参数/)
})
