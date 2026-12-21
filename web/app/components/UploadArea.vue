<template>
  <div class="upload-section space-y-3">
    <div class="flex gap-4">
    <!-- 主上传区域 -->
    <div
      class="upload-area flex-1 relative border-2 border-dashed rounded-xl p-8 text-center transition-all duration-300"
      :class="[
        !configLoaded
          ? 'border-gray-200 dark:border-gray-700 bg-gray-50/50 dark:bg-gray-800/30'
          : isDisabled
            ? 'border-gray-200 dark:border-gray-700 bg-gray-50 dark:bg-gray-800/50 cursor-not-allowed'
            : isDragging
              ? 'border-primary-500 bg-primary-50 dark:bg-primary-900/20'
              : 'border-gray-300 dark:border-gray-600 hover:border-primary-400 dark:hover:border-primary-500 cursor-pointer',
        isUploading ? 'opacity-90' : ''
      ]"
      @click="triggerFileInput"
      @dragover.prevent="handleDragOver"
      @dragleave.prevent="handleDragLeave"
      @drop.prevent="handleDrop"
      tabindex="0"
      @keydown.enter.self="triggerFileInput"
    >
      <!-- 上传中遮罩（带单文件进度条与取消按钮） -->
      <div
        v-if="isUploading"
        class="absolute inset-0 flex items-center justify-center bg-white/90 dark:bg-gray-800/90 backdrop-blur-sm rounded-xl z-10 px-6"
        @click.stop
      >
        <div class="flex flex-col items-center w-full max-w-xs">
          <Loading size="md" />
          <span class="mt-2.5 text-sm font-medium text-gray-700 dark:text-gray-200">
            {{ uploadProgress }}
          </span>
          <div class="w-full mt-2.5 bg-gray-200 dark:bg-gray-700 rounded-full h-2 overflow-hidden">
            <div
              class="bg-primary-500 h-2 rounded-full transition-all duration-150"
              :style="{ width: `${currentFilePercent}%` }"
            ></div>
          </div>
          <div class="mt-2 w-full flex items-center justify-between text-xs text-gray-500 dark:text-gray-400">
            <span class="tabular-nums">{{ currentFilePercent }}%</span>
            <button
              type="button"
              class="text-red-600 dark:text-red-400 hover:underline font-medium"
              @click.stop="cancelLocalUpload"
            >
              取消上传
            </button>
          </div>
        </div>
      </div>

      <!-- 内容区域 - 固定高度避免状态切换时高度变化，移动端增加高度 -->
      <div class="upload-content min-h-[148px]">
        <!-- 加载中骨架屏 - 配置未加载完成时显示 -->
        <template v-if="!configLoaded">
          <!-- 骨架图标 -->
          <div class="mb-4">
            <div class="w-16 h-16 mx-auto rounded-lg bg-gray-200 dark:bg-gray-700 animate-pulse"></div>
          </div>
          <!-- 骨架文字 -->
          <div class="space-y-3">
            <div class="h-7 w-64 mx-auto bg-gray-200 dark:bg-gray-700 rounded animate-pulse"></div>
            <div class="h-5 w-80 mx-auto bg-gray-200 dark:bg-gray-700 rounded animate-pulse"></div>
            <div class="h-5 w-36 mx-auto bg-gray-200 dark:bg-gray-700 rounded animate-pulse"></div>
          </div>
        </template>

        <!-- 禁用状态 -->
        <template v-else-if="isDisabled">
          <!-- 禁用图标 -->
          <div class="mb-4">
            <Icon name="heroicons:no-symbol" class="w-16 h-16 mx-auto text-gray-300 dark:text-gray-600" />
          </div>
          <button v-if="configError" @click.stop="fetchConfig" class="btn-secondary">上传配置加载失败，重试</button>
        <!-- 禁用提示 -->
          <div v-if="!configError" class="space-y-3">
            <p class="text-lg font-medium text-gray-400 dark:text-gray-500">
              匿名上传未开放
            </p>
            <p class="text-sm text-gray-400 dark:text-gray-500">
              请登录后上传媒体
            </p>
            <NuxtLink to="/login" class="btn-primary inline-flex items-center px-4 py-2 text-sm" @click.stop>
              前往登录
            </NuxtLink>
          </div>
        </template>

        <!-- 正常状态 -->
        <template v-else>
          <!-- 上传图标 -->
          <div class="">
            <Icon name="heroicons:cloud-arrow-up" class="w-16 h-16 mx-auto text-gray-400 dark:text-gray-500" />
          </div>

          <div class="mb-3 text-sm" @click.stop>
            <label v-if="authStore.isAuthenticated">上传后可见范围
              <select v-model="visibility" class="input w-auto" aria-label="上传后可见范围">
                <option value="private">仅本人及管理员</option>
                <option value="public">所有访客（公开）</option>
              </select>
            </label>
            <strong v-else>匿名上传将公开，所有访客可见</strong>
          </div>
          <!-- 提示文字 -->
          <div class="space-y-2 sm:space-y-3">
            <p class="text-base sm:text-lg font-medium text-gray-700 dark:text-gray-300">
              <span class="block sm:inline">点击、拖拽或粘贴上传</span>
              <span v-if="authStore.isAuthenticated" class="block sm:inline">
                <span class="hidden sm:inline">{{ ' ' }} 或 {{ ' ' }}</span>
                <span class="sm:hidden"> 或 </span>
                <button type="button"
                  @click.stop="showUrlModal = true"
                  class="hover:text-primary-600 dark:hover:text-primary-500 cursor-pointer hover:underline transition-all duration-300"
                  >使用URL上传</button>
              </span>
            </p>
            <p class="text-xs sm:text-sm text-gray-500 dark:text-gray-400">
              支持 {{ allowedFormats.slice(0, 5).join(' / ').toUpperCase() }}（共 {{ allowedFormats.length }} 种）
              <button type="button" class="text-primary-500 hover:underline" @click.stop="showAllFormats = !showAllFormats">
                {{ showAllFormats ? '收起' : '查看全部' }}
              </button>
              <span v-if="showAllFormats" class="block mt-1 text-xs text-gray-400">{{ allowedFormats.join(' · ').toUpperCase() }}</span>
            </p>
            <p class="text-xs sm:text-sm text-gray-500 dark:text-gray-400">
              单文件最大 {{ formatFileSize(maxFileSize) }}
            </p>
          </div>
        </template>
      </div>

      <!-- 隐藏的文件输入（支持多选） -->
      <input
        ref="fileInput"
        type="file"
        :accept="acceptTypes"
        multiple
        class="hidden"
        @change="handleFileSelect"
      />
    </div>
    </div>

    <!-- 最近上传快捷复制条 -->
    <div
      v-if="recentUploads.length > 0"
      class="card p-3 sm:p-4 bg-white/95 dark:bg-gray-800/95"
    >
      <div class="flex items-center justify-between gap-2 mb-2">
        <span class="text-xs font-medium text-gray-500 dark:text-gray-400">
          最近上传（{{ recentUploads.length }} 项，点击即复制）
        </span>
        <button
          type="button"
          aria-label="收起最近上传"
          class="text-gray-400 hover:text-gray-600 dark:hover:text-gray-200 transition-colors"
          @click="recentUploads = []"
        >
          <Icon name="heroicons:x-mark" class="w-4 h-4" />
        </button>
      </div>
      <div class="divide-y divide-gray-100 dark:divide-gray-700/70">
        <div
          v-for="item in recentUploads"
          :key="item.id || item.uuid || item.filename"
          class="py-1.5 flex flex-wrap items-center justify-between gap-2 text-sm"
        >
          <div class="flex items-center gap-2 min-w-0 flex-1">
            <span
              class="px-1.5 py-0.5 text-[11px] rounded font-medium shrink-0"
              :class="isItemRestricted(item)
                ? 'bg-slate-100 dark:bg-slate-700 text-slate-600 dark:text-slate-300'
                : 'bg-emerald-50 dark:bg-emerald-900/30 text-emerald-700 dark:text-emerald-300'"
            >
              {{ isItemRestricted(item) ? '查看页' : '公开' }}
            </span>
            <span class="truncate text-gray-700 dark:text-gray-200" :title="item.originalName || item.filename">
              {{ item.originalName || item.filename }}
            </span>
          </div>
          <div class="flex items-center gap-1.5 shrink-0">
            <button
              type="button"
              class="px-2.5 py-1 text-xs rounded-md bg-primary-50 dark:bg-primary-900/30 text-primary-600 dark:text-primary-400 hover:bg-primary-100 dark:hover:bg-primary-900/50 transition-colors"
              @click="copyRecentLink(item, 'direct')"
            >
              {{ isItemRestricted(item) ? '复制查看页' : '复制直链' }}
            </button>
            <button
              type="button"
              class="px-2.5 py-1 text-xs rounded-md bg-gray-100 dark:bg-gray-700 text-gray-700 dark:text-gray-200 hover:bg-gray-200 dark:hover:bg-gray-600 transition-colors"
              @click="copyRecentLink(item, 'markdown')"
            >
              Markdown
            </button>
          </div>
        </div>
      </div>
    </div>

    <!-- URL上传弹窗 -->
    <Modal
      :visible="showUrlModal"
      title="从 URL 导入媒体"
      :confirm-text="urlUploadInProgress ? '导入中...' : '上传'"
      :cancel-text="urlUploadInProgress ? '取消导入' : '取消'"
      :confirm-disabled="urlUploadInProgress"
      @close="urlUploadInProgress ? cancelUrlUpload() : closeUrlModal()"
      @confirm="handleUrlUpload"
    >
      <div class="space-y-4">
        <p>{{ visibility === 'public' ? '公开导入，所有访客可见' : '私有导入，仅本人及管理员可见' }}</p>
        <ul v-if="!urlUploadInProgress" class="max-h-32 overflow-auto text-sm text-red-500">
          <li v-for="item in urlUploadItems.filter(item => item.error)" :key="item.url" class="break-all">{{ item.url }} · {{ item.error }}</li>
        </ul>
        <!-- URL输入区域 -->
        <div v-if="!urlUploadInProgress">
          <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
            媒体 URL（每行一个，最多 20 个）
          </label>
          <textarea
            ref="urlInput"
            v-model="imageUrls"
            rows="6"
            placeholder="https://example.com/image1.jpg&#10;https://example.com/image2.jpg&#10;https://example.com/image3.jpg"
            class="w-full px-4 py-2 border rounded-lg focus:ring-2 focus:ring-primary-500 focus:border-primary-500 dark:bg-gray-700 dark:border-gray-600 dark:text-white resize-none font-mono text-sm"
          ></textarea>
          <p class="mt-2 text-sm text-gray-500 dark:text-gray-400">
            输入媒体资源的 HTTP/HTTPS 链接，每行一个，系统将依次下载并保存到本地媒体库
          </p>
        </div>

        <!-- 上传进度展示 -->
        <div v-else class="space-y-3">
          <div class="flex items-center justify-between text-sm text-gray-600 dark:text-gray-400">
            <span>下载进度</span>
            <span>{{ urlUploadProgress.completed }}/{{ urlUploadProgress.total }}</span>
          </div>

          <!-- 进度条 -->
          <div class="w-full bg-gray-200 dark:bg-gray-700 rounded-full h-2">
            <div
              class="bg-primary-500 h-2 rounded-full transition-all duration-300"
              :style="{ width: `${(urlUploadProgress.completed / urlUploadProgress.total) * 100}%` }"
            ></div>
          </div>

          <!-- URL列表状态 -->
          <div class="max-h-64 overflow-y-auto space-y-2">
            <div
              v-for="(item, index) in urlUploadItems"
              :key="index"
              class="flex items-center gap-2 p-2 rounded-lg text-sm"
              :class="{
                'bg-gray-50 dark:bg-gray-800': item.status === 'pending',
                'bg-blue-50 dark:bg-blue-900/20': item.status === 'downloading',
                'bg-green-50 dark:bg-green-900/20': item.status === 'success',
                'bg-red-50 dark:bg-red-900/20': item.status === 'error'
              }"
            >
              <!-- 状态图标 -->
              <div class="flex-shrink-0">
                <Icon
                  v-if="item.status === 'pending'"
                  name="heroicons:clock"
                  class="w-4 h-4 text-gray-400"
                />
                <Icon
                  v-else-if="item.status === 'downloading'"
                  name="heroicons:arrow-down-tray"
                  class="w-4 h-4 text-blue-500 animate-bounce"
                />
                <Icon
                  v-else-if="item.status === 'success'"
                  name="heroicons:check-circle"
                  class="w-4 h-4 text-green-500"
                />
                <Icon
                  v-else-if="item.status === 'error'"
                  name="heroicons:x-circle"
                  class="w-4 h-4 text-red-500"
                />
              </div>

              <!-- URL文本 -->
              <div class="flex-1 min-w-0">
                <p class="truncate text-gray-700 dark:text-gray-300" :title="item.url">
                  {{ item.url }}
                </p>
                <p v-if="item.error" class="text-xs text-red-500 truncate" :title="item.error">
                  {{ item.error }}
                </p>
              </div>

              <!-- 序号 -->
              <span class="flex-shrink-0 text-xs text-gray-400">
                #{{ index + 1 }}
              </span>
            </div>
          </div>
        </div>
      </div>
    </Modal>
  </div>
</template>

<script setup>
import { ref, computed, onMounted, onUnmounted, watch, nextTick } from 'vue'
import { formatFileSize } from '~/utils/format'
import { useAuthStore } from '~/stores/auth'
import { useMediaStore } from '~/stores/media'
import { useSettingsStore } from '~/stores/settings'
import { importUrls, readImportEvents } from '../../shared/importEvents.js'
import { formatMediaLink } from '../../shared/mediaLinks.js'
import { copyToClipboard } from '~/utils/clipboard'
import { useToastStore } from '~/stores/toast'

// 延迟函数
const delay = (ms) => new Promise(resolve => setTimeout(resolve, ms))

const authStore = useAuthStore()
const mediaStore = useMediaStore()
const settingsStore = useSettingsStore()

const toastStore = useToastStore()

const fileInput = ref(null)
const isDragging = ref(false)
const isUploading = ref(false)
const uploadProgress = ref('上传中...')
const currentFilePercent = ref(0)
const recentUploads = ref([])
let activeUploadXhr = null
let uploadCancelled = false
const configLoaded = ref(false)
const showAllFormats = ref(false)
// URL 导入成功数（组件级，handleSSEEvent 与 finally 均可访问——H3 修复作用域）
const urlImportSuccessCount = ref(0)

// URL上传相关
const showUrlModal = ref(false)
const imageUrls = ref('')
const urlInput = ref(null)
const urlUploadInProgress = ref(false)
const urlUploadProgress = ref({ total: 0, completed: 0 })
const urlUploadItems = ref([])

// 监听弹窗打开，自动聚焦输入框
watch(showUrlModal, (visible) => {
  if (visible) {
    nextTick(() => {
      urlInput.value?.focus()
    })
  }
})

// 配置
import { MEDIA_FORMATS, MIME_BY_EXT, normalizeExtension } from '../../shared/mediaFormats.js'
const allowedFormats = ref([...MEDIA_FORMATS])
const maxFileSize = ref(10 * 1024 * 1024) // 10MB
// 初始值为 null，表示配置尚未加载
const publicApiEnabled = ref(null)

// 计算是否禁用上传（未登录且公共上传已禁用）
// 配置未加载时（null），不显示禁用状态，避免闪烁
const isDisabled = computed(() => {
  if (!configLoaded.value || configError.value) return true
  return !authStore.isAuthenticated && publicApiEnabled.value === false
})

// 计算接受的文件类型
const visibility = ref('private')
const acceptTypes = computed(() => allowedFormats.value.flatMap(ext => [MIME_BY_EXT[ext], `.${ext}`]).filter(Boolean).join(','))
const configError = ref(false)
// 获取配置
let configRequest = 0
async function fetchConfig() {
  const request = ++configRequest
  configError.value = false
  configLoaded.value = false
  try {
    const mediaResponse = await fetch('/api/media/config', {
      headers: authStore.isAuthenticated ? authStore.authHeader : {}
    })

    if (!mediaResponse.ok) throw Error('配置不可用')
    if (mediaResponse.ok) {
      const data = await mediaResponse.json()
      if (request !== configRequest) return
      if (!data.success || !data.data?.allowedExtensions?.length) throw Error('上传配置不完整')
      if (data.success) {
        allowedFormats.value = data.data.allowedExtensions || [...MEDIA_FORMATS]
        visibility.value = data.data.defaultUserVisibility === 'public' ? 'public' : 'private'
        publicApiEnabled.value = data.data.allowAnonymousUpload === true

        if (authStore.isAuthenticated) {
          const role = authStore.role
          maxFileSize.value = role === 'admin'
            ? (data.data.adminMaxFileSize || 100 * 1024 * 1024)
            : (data.data.userMaxFileSize || 100 * 1024 * 1024)
        } else {
          maxFileSize.value = data.data.anonymousMaxFileSize || 10 * 1024 * 1024
        }
      }
    }
  } catch (error) {
    if (request !== configRequest) return
    configError.value = true
    console.error('获取媒体配置失败:', error)
  } finally {
    if (request === configRequest) configLoaded.value = true
  }
}

// 触发文件选择
function triggerFileInput() {
  if (!isUploading.value && !isDisabled.value) {
    fileInput.value?.click()
  }
}

// 处理文件选择（支持多文件）
function handleFileSelect(event) {
  const files = event.target.files
  if (files?.length) {
    uploadFiles(Array.from(files))
  }
  // 清空 input 以便重复选择同一文件
  event.target.value = ''
}

// 处理拖拽
function handleDragOver() {
  isDragging.value = true
}

function handleDragLeave() {
  isDragging.value = false
}

function handleDrop(event) {
  isDragging.value = false
  if (isDisabled.value) return
  const files = event.dataTransfer?.files
  if (files?.length) {
    uploadFiles(Array.from(files))
  }
}

// 处理粘贴
function handlePaste(event) {
  if (isDisabled.value) return
  const items = event.clipboardData?.items
  if (!items) return

  const files = []
  for (const item of items) {
    if (item.type.startsWith('image/')) {
      const file = item.getAsFile()
      if (file) {
        files.push(file)
      }
    }
  }

  if (files.length > 0) {
    uploadFiles(files)
  }
}

// SSE abort 控制器（组件级，onUnmounted 统一清理）
let sseAbortController = null

// 全局粘贴监听
function globalPasteHandler(event) {
  // 如果焦点在输入框中，不处理
  if (event.target.tagName === 'INPUT' || event.target.tagName === 'TEXTAREA') {
    return
  }
  handlePaste(event)
}

// 验证单个文件
function validateFile(file) {
  const parts = String(file.name || '').split('.')
  const ext = parts.length > 1 ? normalizeExtension(parts.pop()) : ''
  if (!ext || !allowedFormats.value.includes(ext)) {
    return { valid: false, error: `${file.name}: 不支持的媒体格式` }
  }

  // 验证文件大小
  if (file.size > maxFileSize.value) {
    return { valid: false, error: `${file.name}: 文件大小超过限制` }
  }

  return { valid: true }
}

function isItemRestricted(item) {
  return item?.visibility === 'private' || ['pending', 'failed'].includes(item?.moderationStatus)
}

async function copyRecentLink(item, format = 'direct') {
  const origin = settingsStore.appSettings.siteUrl || (typeof window !== 'undefined' ? window.location.origin : '')
  const text = formatMediaLink(item, format, origin)
  try {
    await copyToClipboard(text)
    toastStore.success(format === 'markdown' ? 'Markdown 链接已复制' : '链接已复制')
  } catch {
    toastStore.error('复制失败')
  }
}

function cancelLocalUpload() {
  uploadCancelled = true
  if (activeUploadXhr && activeUploadXhr.readyState !== XMLHttpRequest.DONE) {
    activeUploadXhr.abort()
    activeUploadXhr = null
  }
}

// 上传单个文件（基于 XMLHttpRequest 提供实时百分比进度与中途取消能力）
function uploadSingleFile(file, audience) {
  return new Promise((resolve) => {
    const formData = new FormData()
    formData.append('file', file)
    if (authStore.isAuthenticated) formData.append('visibility', audience)

    const url = authStore.isAuthenticated ? '/api/upload/private' : '/api/upload/public'
    const xhr = new XMLHttpRequest()
    let uploadBodySent = false
    activeUploadXhr = xhr
    currentFilePercent.value = 0

    xhr.open('POST', url, true)
    if (authStore.isAuthenticated && authStore.authHeader?.Authorization) {
      xhr.setRequestHeader('Authorization', authStore.authHeader.Authorization)
    }

    xhr.upload.onprogress = (evt) => {
      if (evt.lengthComputable && evt.total > 0) {
        currentFilePercent.value = Math.min(99, Math.round((evt.loaded / evt.total) * 100))
        if (evt.loaded >= evt.total) uploadBodySent = true
      }
    }

    xhr.upload.onload = () => {
      uploadBodySent = true
    }

    xhr.onload = () => {
      activeUploadXhr = null
      currentFilePercent.value = 100
      let data = null
      try { data = JSON.parse(xhr.responseText || '{}') } catch {}
      if (xhr.status >= 200 && xhr.status < 300 && data?.success) {
        resolve({ success: true, filename: file.name, media: data.data || null })
      } else {
        const fallback = xhr.status === 413
          ? '文件体积超出服务器限制'
          : (xhr.status >= 500 ? `服务器异常（HTTP ${xhr.status}）` : '上传失败')
        resolve({ success: false, filename: file.name, error: data?.message || fallback })
      }
    }

    xhr.onabort = () => {
      activeUploadXhr = null
      resolve({
        success: false,
        aborted: true,
        mayHaveCommitted: uploadBodySent,
        filename: file.name,
        error: '已取消上传'
      })
    }

    xhr.onerror = () => {
      activeUploadXhr = null
      resolve({ success: false, filename: file.name, error: '网络错误，上传失败' })
    }

    xhr.send(formData)
  })
}

// 上传多个文件（串行上传，避免浏览器并发限制导致失败）
async function uploadFiles(files) {
  // 统一并发守卫：文件选择/拖拽/粘贴三个入口都可能触发（历史上仅选择按钮有守卫）
  if (isUploading.value) {
    toastStore.error('已有上传进行中，请等待完成')
    return
  }

  if (isDisabled.value) return
  const account = authStore.token
  const audience = visibility.value

  // 过滤出有效的媒体文件
  const validFiles = []
  const errors = []

  for (const file of files) {
    const validation = validateFile(file)
    if (validation.valid) {
      validFiles.push(file)
    } else {
      errors.push(validation.error)
    }
  }

  // 显示验证错误
  if (errors.length > 0) {
    errors.forEach(err => toastStore.error(err))
  }

  if (validFiles.length === 0) {
    return
  }

  isUploading.value = true
  uploadCancelled = false
  currentFilePercent.value = 0
  let successCount = 0
  let failCount = 0
  let abortedResult = null
  const beforeTotal = Number(mediaStore.pagination?.total || 0)
  const beforeFirstId = mediaStore.mediaItems?.[0]?.id || null
  const uploadedItems = []

  try {
    // 串行上传，每次间隔 100ms 避免给服务器造成压力
    for (let i = 0; i < validFiles.length; i++) {
      if (uploadCancelled) break
      const file = validFiles[i]
      uploadProgress.value = `上传中 (${i + 1}/${validFiles.length})...`

      if (account !== authStore.token || isDisabled.value) {
        toastStore.error('登录状态已变化，已停止剩余上传')
        break
      }
      try {
        const result = await uploadSingleFile(file, audience)
        if (result.aborted) {
          abortedResult = result
          break
        }
        if (result.success) {
          successCount++
          if (result.media) uploadedItems.unshift(result.media)
        } else {
          failCount++
          toastStore.error(`${result.filename}: ${result.error}`)
        }
      } catch (error) {
        failCount++
        toastStore.error(`${file.name}: 上传失败`)
      }

      // 如果不是最后一个文件，等待 100ms 再上传下一个
      if (i < validFiles.length - 1 && !uploadCancelled) {
        await delay(100)
      }
    }

    // 显示最终结果与最近上传快捷复制条
    if (successCount > 0) {
      if (uploadedItems.length > 0) {
        recentUploads.value = [...uploadedItems, ...recentUploads.value].slice(0, 5)
      }
      await mediaStore.fetchMedia(true)
      if (abortedResult) {
        const afterTotal = Number(mediaStore.pagination?.total || 0)
        const afterFirstId = mediaStore.mediaItems?.[0]?.id || null
        const committedAfterCancel = afterTotal > beforeTotal + successCount ||
          (afterFirstId && afterFirstId !== uploadedItems[0]?.id && afterFirstId !== beforeFirstId)
        if (committedAfterCancel || abortedResult.mayHaveCommitted) {
          toastStore.warning(`已完成 ${successCount} 项，后续取消的请求已发往服务端，列表已刷新核对`)
        } else {
          toastStore.success(`已取消剩余上传（已完成 ${successCount} 项）`)
        }
      } else if (failCount > 0) {
        toastStore.success(`成功上传 ${successCount} 项，失败 ${failCount} 项`)
      } else {
        toastStore.success(`成功上传 ${successCount} 个媒体项`)
      }
    } else if (abortedResult) {
      // 取消前请求体可能已送达服务端（例如小文件或响应收尾阶段），始终刷新列表以服务端状态为准
      await mediaStore.fetchMedia(true)
      const afterTotal = Number(mediaStore.pagination?.total || 0)
      const afterFirstId = mediaStore.mediaItems?.[0]?.id || null
      const committed = afterTotal > beforeTotal || (afterFirstId && afterFirstId !== beforeFirstId)
      if (committed) {
        toastStore.warning('已取消上传；当前文件已发往服务端并保存，已自动刷新列表核对')
      } else if (abortedResult.mayHaveCommitted) {
        toastStore.warning('已取消上传；当前文件已发往服务端，已自动刷新列表核对')
      } else {
        toastStore.success('已取消上传')
      }
    }
  } catch (error) {
    console.error('上传失败:', error)
    toastStore.error('上传失败，请稍后重试')
  } finally {
    isUploading.value = false
    uploadCancelled = false
    activeUploadXhr = null
    currentFilePercent.value = 0
    uploadProgress.value = '上传中...'
  }
}

// 取消 URL 导入
function cancelUrlUpload() {
  if (sseAbortController) {
    sseAbortController.abort()
    sseAbortController = null
    toastStore.info ? toastStore.info('已取消导入') : toastStore.success('已取消导入')
  }
}

// 关闭URL上传弹窗
function closeUrlModal() {
  if (urlUploadInProgress.value) {
    return
  }
  showUrlModal.value = false
  imageUrls.value = ''
  urlUploadItems.value = []
  urlUploadProgress.value = { total: 0, completed: 0 }
}

// 处理URL上传（支持多个URL）
async function handleUrlUpload() {
  // 如果正在上传，不重复触发
  if (urlUploadInProgress.value) {
    return
  }

  // 解析多行URL
  const urls = importUrls(imageUrls.value)
  urlImportSuccessCount.value = 0
  if (urls.length === 0) {
    toastStore.error('请输入至少一个媒体 URL')
    return
  }

  // 限制数量
  if (urls.length > 20) {
    toastStore.error('最多支持20个URL')
    return
  }

  // 验证所有URL格式
  const invalidUrls = []
  for (const url of urls) {
    try {
      const urlObj = new URL(url)
      if (!['http:', 'https:'].includes(urlObj.protocol)) {
        invalidUrls.push(url)
      }
    } catch (e) {
      invalidUrls.push(url)
    }
  }

  if (invalidUrls.length > 0) {
    toastStore.error(`${invalidUrls.length} 个URL格式无效`)
    return
  }

  // 初始化上传状态
  urlUploadInProgress.value = true
  urlUploadProgress.value = { total: urls.length, completed: 0 }
  urlUploadItems.value = urls.map(url => ({
    url,
    status: 'pending',
    error: null,
    data: null
  }))

  const abortController = new AbortController()
  // U2：赋给组件级变量，onUnmounted 统一 abort（此前声明后从未赋值）
  sseAbortController = abortController

  try {
    // 使用fetch发送POST请求，然后读取SSE响应
    const response = await fetch('/api/upload/urls', {
      signal: abortController.signal,
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        ...authStore.authHeader
      },
      body: JSON.stringify({ urls, visibility: visibility.value })
    })

    if (!response.ok) {
      let errorData = null
      try { errorData = await response.json() } catch {}
      throw new Error(errorData?.message || (response.status === 413 ? '请求体超出限制' : `上传失败（HTTP ${response.status}）`))
    }

    await readImportEvents(response.body, handleSSEEvent)
  } catch (error) {
    if (error?.name !== 'AbortError') {
      console.error('URL上传失败:', error)
      toastStore.error(error.message || '上传失败，请稍后重试')
    }
  } finally {
    urlUploadInProgress.value = false
    sseAbortController = null
    if (urlImportSuccessCount.value > 0) {
      await mediaStore.fetchMedia(true)
    }
  }
}

// 处理SSE事件
function handleSSEEvent(eventType, data) {
  switch (eventType) {
    case 'start':
      // 开始事件，可以更新总数
      urlUploadProgress.value.total = data.total
      break

    case 'progress':
      // 进度事件，更新对应URL的状态
      const index = data.index - 1 // 后端是1-based
      if (index >= 0 && index < urlUploadItems.value.length) {
        urlUploadItems.value[index].status = data.status
        if (data.error) {
          urlUploadItems.value[index].error = data.error
        }
        if (data.data) {
          urlUploadItems.value[index].data = data.data
        }
        // 更新完成数
        if (data.status === 'success' || data.status === 'error') {
          urlUploadProgress.value.completed = data.index
        }
      }
      break

    case 'complete':
      // 完成事件
      const { successCount, failCount } = data
      urlImportSuccessCount.value = successCount
      if (successCount > 0 && failCount === 0) {
        toastStore.success(`成功导入 ${successCount} 个媒体项`)
      } else if (successCount > 0 && failCount > 0) {
        toastStore.success(`成功 ${successCount} 项，失败 ${failCount} 项`)
      } else if (failCount > 0) {
        toastStore.error(`全部下载失败`)
      }
      if (failCount) {
        urlUploadItems.value = data.results.filter(item => !item.success)
        imageUrls.value = urlUploadItems.value.map(item => item.url).join('\n')
      } else {
        showUrlModal.value = false
        imageUrls.value = ''
        urlUploadItems.value = []
      }
      break

    case 'error':
      // 错误事件
      toastStore.error(data.message || '上传过程中发生错误')
      break
  }
}

watch(() => authStore.isAuthenticated, fetchConfig)

onMounted(async () => {
  await fetchConfig()
  document.addEventListener('paste', globalPasteHandler)
})

onUnmounted(() => {
  document.removeEventListener('paste', globalPasteHandler)
  sseAbortController?.abort()
  activeUploadXhr?.abort()
})
</script>

<style scoped>
.upload-area:focus {
  outline: none;
  @apply ring-2 ring-primary-500 ring-offset-2;
}
</style>
