import net from 'node:net'
import { setTimeout as delay } from 'node:timers/promises'

function bindEphemeral(host = '127.0.0.1') {
  return new Promise((resolve, reject) => {
    const server = net.createServer()
    server.unref()
    server.once('error', reject)
    server.listen(0, host, () => {
      const addr = server.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      if (!Number.isInteger(port) || port < 1 || port > 65535) {
        server.close(() => reject(new Error(`分配回环端口失败：${String(port)}`)))
        return
      }
      resolve({ server, port })
    })
  })
}

function closeServer(server) {
  return new Promise((resolve, reject) => {
    server.close((error) => (error ? reject(error) : resolve()))
  })
}

/**
 * Reserve N distinct ephemeral loopback ports by holding all listeners open simultaneously
 * before releasing them.
 */
export async function reserveLoopbackPorts(count, { host = '127.0.0.1' } = {}) {
  if (!Number.isInteger(count) || count < 1) {
    throw new Error(`端口数量必须为正整数：${String(count)}`)
  }
  const bound = []
  try {
    for (let index = 0; index < count; index += 1) {
      bound.push(await bindEphemeral(host))
    }
    return bound.map((entry) => entry.port)
  } finally {
    await Promise.allSettled(bound.map((entry) => closeServer(entry.server)))
  }
}

export async function reserveLoopbackPort(options) {
  const [port] = await reserveLoopbackPorts(1, options)
  return port
}

/**
 * Hold an ephemeral loopback port open for deterministic port-conflict verification.
 */
export async function occupyLoopbackPort({ host = '127.0.0.1' } = {}) {
  const { server, port } = await bindEphemeral(host)
  let closed = false
  return {
    port,
    async close() {
      if (closed) return
      closed = true
      await closeServer(server)
    },
  }
}

export function isPortListening(port, { host = '127.0.0.1', timeoutMs = 1_000 } = {}) {
  return new Promise((resolve) => {
    const socket = net.createConnection({ host, port })
    let settled = false
    const settle = (listening) => {
      if (settled) return
      settled = true
      socket.destroy()
      resolve(listening)
    }
    socket.setTimeout(timeoutMs)
    socket.once('connect', () => settle(true))
    socket.once('timeout', () => settle(false))
    socket.once('error', () => settle(false))
  })
}

export async function waitForPortClosed(
  port,
  { host = '127.0.0.1', timeoutMs = 15_000, intervalMs = 200 } = {},
) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (!(await isPortListening(port, { host }))) return true
    await delay(intervalMs)
  }
  return !(await isPortListening(port, { host }))
}
