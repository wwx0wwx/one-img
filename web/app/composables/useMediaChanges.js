// 仅通知同源的其他标签页重新查询，不传输文件名、身份或凭证。
import { onMounted, onUnmounted } from 'vue'

export function notifyMediaChanges() {
  if (!import.meta.client || !window.BroadcastChannel) return
  const channel = new BroadcastChannel('oneimg-media-changed')
  channel.postMessage('refresh')
  channel.close()
}

export function useMediaChanges(refresh) {
  let channel
  onMounted(() => {
    if (!window.BroadcastChannel) return
    channel = new BroadcastChannel('oneimg-media-changed')
    channel.onmessage = refresh
  })
  onUnmounted(() => channel?.close())
}
