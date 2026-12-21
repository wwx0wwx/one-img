<template>
  <div class="card p-5 space-y-5">
    <div class="flex items-center gap-3">
      <div class="p-1.5 bg-primary-100 dark:bg-primary-900/30 rounded-lg">
        <Icon name="heroicons:cloud-arrow-up" class="w-4 h-4 text-primary-600 dark:text-primary-400" />
      </div>
      <div>
        <h2 class="text-base font-semibold text-gray-900 dark:text-white">上传与导入 API</h2>
        <p class="text-xs text-gray-500 dark:text-gray-400">支持匿名上传、API Key/Bearer 私有上传及 URL 导入</p>
      </div>
    </div>

    <div class="space-y-2">
      <div class="flex items-center gap-3 p-3 bg-blue-50 dark:bg-blue-900/20 rounded-lg">
        <Icon name="heroicons:globe-alt" class="w-4 h-4 text-blue-600 dark:text-blue-400 flex-shrink-0" />
        <div class="flex-1 min-w-0">
          <div class="flex items-center gap-2 flex-wrap">
            <span class="px-1.5 py-0.5 text-xs font-medium bg-green-100 dark:bg-green-900/30 text-green-600 dark:text-green-400 rounded">POST</span>
            <code class="text-sm text-gray-700 dark:text-gray-300 font-mono truncate">{{ baseUrl }}/api/upload/public</code>
          </div>
          <p class="text-xs text-gray-500 dark:text-gray-400 mt-0.5">匿名上传（需先开启匿名上传），总是公开</p>
        </div>
      </div>
      <div class="flex items-center gap-3 p-3 bg-purple-50 dark:bg-purple-900/20 rounded-lg">
        <Icon name="heroicons:lock-closed" class="w-4 h-4 text-purple-600 dark:text-purple-400 flex-shrink-0" />
        <div class="flex-1 min-w-0">
          <div class="flex items-center gap-2 flex-wrap">
            <span class="px-1.5 py-0.5 text-xs font-medium bg-green-100 dark:bg-green-900/30 text-green-600 dark:text-green-400 rounded">POST</span>
            <code class="text-sm text-gray-700 dark:text-gray-300 font-mono truncate">{{ baseUrl }}/api/upload/private</code>
          </div>
          <p class="text-xs text-gray-500 dark:text-gray-400 mt-0.5">默认私有。需 <code class="text-purple-600 dark:text-purple-400">X-API-Key</code> 或 <code class="text-purple-600 dark:text-purple-400">Authorization: Bearer</code> 请求头；支持 <code>multipart/form-data</code>（字段 <code>file</code> 或 <code>image</code>）或 JSON <code>base64</code>（解码上限 12MB）</p>
        </div>
      </div>
      <div class="flex items-center gap-3 p-3 bg-amber-50 dark:bg-amber-900/20 rounded-lg">
        <Icon name="heroicons:link" class="w-4 h-4 text-amber-600 dark:text-amber-400 flex-shrink-0" />
        <div class="flex-1 min-w-0">
          <div class="flex items-center gap-2 flex-wrap">
            <span class="px-1.5 py-0.5 text-xs font-medium bg-green-100 dark:bg-green-900/30 text-green-600 dark:text-green-400 rounded">POST</span>
            <code class="text-sm text-gray-700 dark:text-gray-300 font-mono truncate">{{ baseUrl }}/api/upload/url</code>
          </div>
          <p class="text-xs text-gray-500 dark:text-gray-400 mt-0.5">URL 导入（单个或最多 20 个数组，仅公网 HTTP/HTTPS，不跟随重定向，省略 <code>visibility</code> 默认私有）</p>
        </div>
      </div>
    </div>

    <p class="text-sm text-gray-600 dark:text-gray-300">
      认证上传可显式提交 <code>visibility=public</code> 设为公开；私有文件请分享 <code>viewUrl</code>，原始直链 <code>fullUrl</code> 需要鉴权。常见状态码：<code>400</code> 参数/格式不符、<code>401</code> 未认证、<code>403</code> 无权限或拉黑、<code>409</code> 版本冲突、<code>413</code> 超体积、<code>429</code> 限流/并发满。
    </p>

    <div>
      <h4 class="text-sm font-medium text-gray-700 dark:text-gray-300 mb-1.5">curl 示例</h4>
      <pre class="bg-gray-900 text-gray-100 rounded-lg p-3 text-xs overflow-x-auto"><code>{{ curlExample }}</code></pre>
    </div>

    <div>
      <h4 class="text-sm font-medium text-gray-700 dark:text-gray-300 mb-1.5">响应格式</h4>
      <div class="relative">
        <pre class="bg-gray-900 text-gray-100 rounded-lg p-3 text-sm overflow-x-auto"><code>{{ responseExample }}</code></pre>
        <button
          @click="copyResponse"
          class="absolute top-1.5 right-1.5 p-1.5 text-gray-400 hover:text-white transition-colors"
          title="复制代码"
        >
          <Icon name="heroicons:clipboard-document" class="w-4 h-4" />
        </button>
      </div>
    </div>
  </div>
</template>

<script setup>
import { computed } from 'vue'
import { useToastStore } from '~/stores/toast'
import { copyToClipboard } from '~/utils/clipboard'

const toastStore = useToastStore()
const baseUrl = computed(() => import.meta.client ? window.location.origin : '')

const curlExample = computed(() => `curl -X POST "${baseUrl.value}/api/upload/private" \\
  -H "X-API-Key: sk-your-key" \\
  -F "file=@./demo.png" \\
  -F "visibility=private"

curl -X POST "${baseUrl.value}/api/upload/url" \\
  -H "X-API-Key: sk-your-key" \\
  -H "Content-Type: application/json" \\
  -d '{"url":"https://example.com/demo.png","visibility":"private"}'`)

const responseExample = computed(() => `{
  "success": true,
  "data": {
    "id": "media-id",
    "uuid": "media-uuid",
    "url": "/i/media-uuid.mp4",
    "viewUrl": "${baseUrl.value}/view/media-uuid",
    "fullUrl": "${baseUrl.value}/i/media-uuid.mp4",
    "filename": "media-uuid.mp4",
    "originalName": "demo.mp4",
    "format": "mp4",
    "mediaType": "video",
    "mimeType": "video/mp4",
    "visibility": "private",
    "ownerName": "demo-user",
    "size": 123456
  }
}`)

function copyResponse() {
  copyToClipboard(responseExample.value).then(() => {
    toastStore.success('代码已复制到剪贴板')
  }).catch(() => {
    toastStore.error('复制失败')
  })
}
</script>
