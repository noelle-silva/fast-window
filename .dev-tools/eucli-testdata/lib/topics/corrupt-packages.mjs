/**
 * corrupt-packages：单独冻结的坏应用包样本。
 *
 * 三个独立子目录分别对应真实注册/安装链路上的三种失败：
 * - missing-manifest：只有 exe，向上找不到 fw-app.json；
 * - invalid-type：清单 type 非法；
 * - identity-mismatch：注册目标不是清单声明的 windowsExecutable；
 * 另加一个含 `../` 成员的 zip，供安装器解压阶段的路径穿越拒收核验。
 */
import { jsonText } from '../tree.mjs'
import { createStoredZip } from '../zip.mjs'

const INVALID_TYPE_MANIFEST = {
  type: 'daemon-app',
  id: 'invalid-type',
  name: '非法类型应用',
  version: '1.0.0',
  package: { windowsExecutable: 'invalid-type.exe', icon: '🧨' },
  commands: [{ id: 'open', title: '打开' }],
}

const IDENTITY_MISMATCH_MANIFEST = {
  type: 'desktop-app',
  id: 'identity-mismatch',
  name: '身份不匹配应用',
  version: '1.0.0',
  package: { windowsExecutable: 'declared.exe', icon: '🧷' },
  commands: [{ id: 'open', title: '打开' }],
}

const TRAVERSAL_MANIFEST = {
  type: 'desktop-app',
  id: 'traversal-demo',
  name: '路径穿越样本',
  version: '1.0.0',
  package: { windowsExecutable: 'traversal-demo.exe', icon: '🧪' },
  commands: [{ id: 'open', title: '打开' }],
}

function exeBytes(appId) {
  return Buffer.from(`MZ eucli-testdata corrupt sample: ${appId}\n`, 'utf8')
}

export function apply() {
  const traversalZip = createStoredZip([
    { name: 'fw-app.json', data: jsonText(TRAVERSAL_MANIFEST) },
    { name: 'traversal-demo.exe', data: exeBytes('traversal-demo') },
    { name: '../escaped-traversal.txt', data: Buffer.from('this member must never escape the package root\n', 'utf8') },
  ])

  return {
    files: new Map([
      ['corrupt-packages/missing-manifest/placeholder.exe', exeBytes('missing-manifest')],
      ['corrupt-packages/invalid-type/package/fw-app.json', jsonText(INVALID_TYPE_MANIFEST)],
      ['corrupt-packages/invalid-type/package/invalid-type.exe', exeBytes('invalid-type')],
      ['corrupt-packages/identity-mismatch/package/fw-app.json', jsonText(IDENTITY_MISMATCH_MANIFEST)],
      ['corrupt-packages/identity-mismatch/package/declared.exe', exeBytes('identity-mismatch')],
      ['corrupt-packages/identity-mismatch/package/undeclared.exe', exeBytes('identity-mismatch-undeclared')],
      ['corrupt-packages/path-traversal/path-traversal.zip', traversalZip],
    ]),
  }
}
