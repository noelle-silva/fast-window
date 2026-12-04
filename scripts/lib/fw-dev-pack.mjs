// fw-dev 发布资产的打包：把一个二进制摆成发布所需的三个文件。
//
// 产物形状与既有条目同构：zip 包 + 裸可执行文件 + SHA256SUMS。
// 三个文件一起发，是因为使用者可能只取其中一个：
// 要方便就下 zip，要快就下 exe，要校验就下清单。
import fs from 'node:fs/promises'
import path from 'node:path'
import { deflateRawSync } from 'node:zlib'
import { CLI_BIN_NAME, releaseZipName } from './fw-dev-release.mjs'
import { sha256FileHex } from './host-support.mjs'

/// SHA256SUMS 的文件名：既有条目用的就是这个名字。
export const CHECKSUM_FILE_NAME = 'SHA256SUMS.txt'

// CRC32 查表：ZIP 的文件头需要它，Node 自带的 zlib 不提供。
const CRC32_TABLE = (() => {
  const table = new Uint32Array(256)
  for (let i = 0; i < 256; i++) {
    let c = i
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    table[i] = c >>> 0
  }
  return table
})()

function crc32(buffer) {
  let crc = 0xffffffff
  for (const byte of buffer) crc = CRC32_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8)
  return (crc ^ 0xffffffff) >>> 0
}

/// 打一个只含单个文件的最小 ZIP（deflate）。
///
/// 只用到「把 exe 装进压缩包」这一件事，所以不引入第三方依赖：
/// 一个本地条目、无目录、无注释，格式足够且能被系统解压器直接打开。
export function buildSingleFileZip(name, content) {
  const nameBytes = Buffer.from(name, 'utf8')
  const packed = deflateRawSync(content, { level: 9 })
  const crc = crc32(content)

  const local = Buffer.alloc(30)
  local.writeUInt32LE(0x04034b50, 0) // 本地文件头
  local.writeUInt16LE(20, 4) // 解压所需版本
  local.writeUInt16LE(0x0800, 6) // 标志位：文件名为 UTF-8
  local.writeUInt16LE(8, 8) // 压缩方法：deflate
  local.writeUInt16LE(0, 10) // 修改时间
  local.writeUInt16LE(0x21, 12) // 修改日期（1980-01-01，避免假装有构建时间）
  local.writeUInt32LE(crc, 14)
  local.writeUInt32LE(packed.length, 18)
  local.writeUInt32LE(content.length, 22)
  local.writeUInt16LE(nameBytes.length, 26)
  local.writeUInt16LE(0, 28) // 额外字段长度

  const centralOffset = local.length + nameBytes.length + packed.length

  const central = Buffer.alloc(46)
  central.writeUInt32LE(0x02014b50, 0) // 中央目录头
  central.writeUInt16LE(20, 4) // 创建版本
  central.writeUInt16LE(20, 6) // 解压所需版本
  central.writeUInt16LE(0x0800, 8)
  central.writeUInt16LE(8, 10)
  central.writeUInt16LE(0, 12)
  central.writeUInt16LE(0x21, 14)
  central.writeUInt32LE(crc, 16)
  central.writeUInt32LE(packed.length, 20)
  central.writeUInt32LE(content.length, 24)
  central.writeUInt16LE(nameBytes.length, 28)
  central.writeUInt16LE(0, 30) // 额外字段
  central.writeUInt16LE(0, 32) // 注释
  central.writeUInt16LE(0, 34) // 磁盘号
  central.writeUInt16LE(0, 36) // 内部属性
  central.writeUInt32LE(0, 38) // 外部属性
  central.writeUInt32LE(0, 42) // 本地头偏移

  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0) // 中央目录结束
  end.writeUInt16LE(0, 4) // 磁盘号
  end.writeUInt16LE(0, 6) // 中央目录起始磁盘
  end.writeUInt16LE(1, 8) // 本盘条目数
  end.writeUInt16LE(1, 10) // 条目总数
  end.writeUInt32LE(central.length + nameBytes.length, 12)
  end.writeUInt32LE(centralOffset, 16)
  end.writeUInt16LE(0, 20) // 注释长度

  return Buffer.concat([local, nameBytes, packed, central, nameBytes, end])
}

/// 校验和清单：`<sha256>  <文件名>`，GNU coreutils 的格式。
export function buildChecksumText(entries) {
  return `${entries.map(entry => `${entry.sha256}  ${entry.name}`).join('\n')}\n`
}

/// 把二进制摆成发布所需的三个资产文件，返回它们的路径。
///
/// 输出目录每次清空重建：留下上一版的文件会让打包产物与版本号对不上，
/// 而这类错通常要到使用者下载时才发现。
export async function packReleaseAssets({ binaryPath, version, outDir, platform, arch }) {
  await fs.rm(outDir, { recursive: true, force: true })
  await fs.mkdir(outDir, { recursive: true })

  const content = await fs.readFile(binaryPath)
  const exeName = process.platform === 'win32' ? `${CLI_BIN_NAME}.exe` : CLI_BIN_NAME
  const zipName = releaseZipName(version, platform, arch)

  const exePath = path.join(outDir, exeName)
  const zipPath = path.join(outDir, zipName)
  await fs.writeFile(exePath, content)
  await fs.writeFile(zipPath, buildSingleFileZip(exeName, content))

  const checksumPath = path.join(outDir, CHECKSUM_FILE_NAME)
  const checksumText = buildChecksumText([
    { sha256: await sha256FileHex(exePath), name: exeName },
    { sha256: await sha256FileHex(zipPath), name: zipName },
  ])
  await fs.writeFile(checksumPath, checksumText)

  return [exePath, zipPath, checksumPath]
}
