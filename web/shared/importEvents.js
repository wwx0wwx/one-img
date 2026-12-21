export function importUrls(text) {
  return [...new Set(text.split('\n').map(value => value.trim()).filter(Boolean))]
}

// 按空行切分完整事件，保留跨块 UTF-8、CRLF、事件名和数据。
export async function readImportEvents(stream, notify) {
  const reader = stream.getReader()
  const decoder = new TextDecoder()
  let pending = ''
  let complete = false
  try {
    while (true) {
      const { value, done } = await reader.read()
      pending += decoder.decode(value, { stream: !done })
      const parts = pending.split(/\r?\n\r?\n/)
      pending = parts.pop()
      for (const part of parts) {
        const lines = part.split(/\r?\n/)
        const type = lines.find(line => line.startsWith('event:'))?.slice(6).trim()
        const data = lines.filter(line => line.startsWith('data:')).map(line => line.slice(5)).join('\n')
        if (!type || !data) continue
        notify(type, JSON.parse(data))
        if (type === 'complete' || type === 'error') complete = true
      }
      if (done) break
    }
  } finally { reader.releaseLock() }
  if (!complete) throw Error('导入连接中断，请核对媒体列表后重试')
}
