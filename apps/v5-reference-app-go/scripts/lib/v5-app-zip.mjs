import { readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { deflateRawSync } from 'node:zlib'

const zipEndOfCentralDirectorySignature = 0x06054b50
const zipCentralDirectorySignature = 0x02014b50
const zipLocalHeaderSignature = 0x04034b50
const zipUTF8Flag = 0x0800
const zipMethodDeflate = 8

const crc32Table = buildCrc32Table()

function buildCrc32Table() {
  const table = new Uint32Array(256)
  for (let index = 0; index < 256; index += 1) {
    let value = index
    for (let bit = 0; bit < 8; bit += 1) {
      value = (value & 1) === 1 ? 0xedb88320 ^ (value >>> 1) : value >>> 1
    }
    table[index] = value >>> 0
  }
  return table
}

function crc32(buffer) {
  let checksum = 0xffffffff
  for (const byte of buffer) {
    checksum = crc32Table[(checksum ^ byte) & 0xff] ^ (checksum >>> 8)
  }
  return (checksum ^ 0xffffffff) >>> 0
}

function collectFiles(sourceDir) {
  const files = []
  const walk = (currentDir, prefix) => {
    const entries = readdirSync(currentDir, { withFileTypes: true }).sort((left, right) =>
      left.name.localeCompare(right.name),
    )
    for (const entry of entries) {
      const absolute = path.join(currentDir, entry.name)
      const relative = prefix === '' ? entry.name : `${prefix}/${entry.name}`
      if (entry.isDirectory()) {
        walk(absolute, relative)
      } else if (entry.isFile()) {
        files.push({ absolute, relative, modified: statSync(absolute).mtime })
      }
    }
  }
  walk(sourceDir, '')
  return files
}

function toDosDateTime(date) {
  const year = Math.max(date.getFullYear(), 1980)
  const time = (date.getHours() << 11) | (date.getMinutes() << 5) | (Math.floor(date.getSeconds() / 2) & 0x1f)
  const day = ((year - 1980) << 9) | ((date.getMonth() + 1) << 5) | date.getDate()
  return { time, date: day }
}

export function packZipDirectory(sourceDir, targetPath) {
  const files = collectFiles(sourceDir)
  if (files.length > 0xffff) {
    throw new Error('商店包文件数量超出普通 ZIP 上限')
  }
  const localParts = []
  const centralParts = []
  let offset = 0
  for (const file of files) {
    const name = Buffer.from(file.relative, 'utf8')
    const data = readFileSync(file.absolute)
    const compressed = deflateRawSync(data)
    const checksum = crc32(data)
    const stamps = toDosDateTime(file.modified)
    const flags = /[^\x00-\x7f]/.test(file.relative) ? zipUTF8Flag : 0

    const localHeader = Buffer.alloc(30)
    localHeader.writeUInt32LE(zipLocalHeaderSignature, 0)
    localHeader.writeUInt16LE(20, 4)
    localHeader.writeUInt16LE(flags, 6)
    localHeader.writeUInt16LE(zipMethodDeflate, 8)
    localHeader.writeUInt16LE(stamps.time, 10)
    localHeader.writeUInt16LE(stamps.date, 12)
    localHeader.writeUInt32LE(checksum, 14)
    localHeader.writeUInt32LE(compressed.length, 18)
    localHeader.writeUInt32LE(data.length, 22)
    localHeader.writeUInt16LE(name.length, 26)
    localHeader.writeUInt16LE(0, 28)
    localParts.push(localHeader, name, compressed)

    const centralHeader = Buffer.alloc(46)
    centralHeader.writeUInt32LE(zipCentralDirectorySignature, 0)
    centralHeader.writeUInt16LE(20, 4)
    centralHeader.writeUInt16LE(20, 6)
    centralHeader.writeUInt16LE(flags, 8)
    centralHeader.writeUInt16LE(zipMethodDeflate, 10)
    centralHeader.writeUInt16LE(stamps.time, 12)
    centralHeader.writeUInt16LE(stamps.date, 14)
    centralHeader.writeUInt32LE(checksum, 16)
    centralHeader.writeUInt32LE(compressed.length, 20)
    centralHeader.writeUInt32LE(data.length, 24)
    centralHeader.writeUInt16LE(name.length, 28)
    centralHeader.writeUInt16LE(0, 30)
    centralHeader.writeUInt16LE(0, 32)
    centralHeader.writeUInt16LE(0, 34)
    centralHeader.writeUInt16LE(0, 36)
    centralHeader.writeUInt32LE(0, 38)
    centralHeader.writeUInt32LE(offset, 42)
    centralParts.push(centralHeader, name)

    offset += localHeader.length + name.length + compressed.length
  }
  const centralDirectory = Buffer.concat(centralParts)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(zipEndOfCentralDirectorySignature, 0)
  end.writeUInt16LE(0, 4)
  end.writeUInt16LE(0, 6)
  end.writeUInt16LE(files.length, 8)
  end.writeUInt16LE(files.length, 10)
  end.writeUInt32LE(centralDirectory.length, 12)
  end.writeUInt32LE(offset, 16)
  end.writeUInt16LE(0, 20)
  try {
    writeFileSync(targetPath, Buffer.concat([...localParts, centralDirectory, end]))
  } catch (error) {
    throw new Error(`创建商店包失败：${error.message}`)
  }
}
