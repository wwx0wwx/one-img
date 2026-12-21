<template>
  <div class="max-w-4xl mx-auto px-4 sm:px-6 lg:px-8 py-8">
    <h1 class="text-2xl font-bold text-gray-900 dark:text-white mb-8">数据统计</h1>

    <div class="space-y-6">
      <div class="card p-6">
        <div v-if="statsError" class="mb-4 p-3 rounded-lg bg-red-50 dark:bg-red-900/20 border border-red-200 dark:border-red-800 text-sm text-red-700 dark:text-red-300 flex items-center justify-between">
            <span>{{ statsError }}</span>
            <button class="btn-secondary text-xs" @click="refreshStats">重试</button>
          </div>
          <h2 class="text-lg font-semibold text-gray-900 dark:text-white mb-4">数据管理</h2>

        <div class="space-y-4">
          <div class="flex items-center justify-between p-4 bg-gray-50 dark:bg-gray-800/50 rounded-lg">
            <div>
              <h3 class="font-medium text-gray-900 dark:text-white">回收站</h3>
              <p class="text-sm text-gray-500 dark:text-gray-400">
                删除后保留 30 天，到期后自动清理。恢复不会解除审核限制。
              </p>
              <p class="text-sm text-orange-600 dark:text-orange-400 mt-1">
                <span class="mr-6">总量：{{ stats.deletedImagesCount }}</span>
                占用空间：{{ formatFileSize(stats.deletedSize) }}
              </p>
            </div>
            <div class="flex items-center gap-4">
              <button
                @click="prepareCleanup('trash')"
                class="btn-danger"
                :disabled="stats.deletedImagesCount === 0"
              >
                清空回收站
              </button>
            </div>
          </div>

          <details
            v-for="group in ['trash', 'failed']"
            :key="group"
            class="border border-gray-200 dark:border-gray-700 rounded-lg overflow-hidden"
          >
            <summary class="cursor-pointer select-none px-4 py-3 bg-gray-50 dark:bg-gray-800/50 text-sm font-medium text-gray-800 dark:text-gray-200 hover:bg-gray-100 dark:hover:bg-gray-800 transition-colors">
              {{ group === 'trash' ? '查看和恢复已删除文件' : '待人工处理的审核任务' }}（{{ audit[group].length }}）
            </summary>
            <div v-if="audit[group].length === 0" class="px-4 py-6 text-center text-sm text-gray-500 dark:text-gray-400">
              {{ group === 'trash' ? '回收站暂无文件' : '暂无待人工处理的审核任务' }}
            </div>
            <ul v-else class="max-h-72 overflow-y-auto divide-y divide-gray-200 dark:divide-gray-700 px-4">
              <li v-for="row in audit[group]" :key="row.id" class="flex flex-wrap items-center justify-between py-3 gap-3">
                <div class="min-w-0 flex-1">
                  <button
                    type="button"
                    class="text-sm font-medium text-primary-600 dark:text-primary-400 hover:underline text-left break-all"
                    @click="previewAuditRow(row, group)"
                  >
                    {{ row.name }}
                  </button>
                  <div class="text-xs text-gray-500 dark:text-gray-400 mt-0.5 flex flex-wrap gap-x-3 gap-y-0.5">
                    <span>{{ formatFileSize(row.size) }}</span>
                    <span v-if="row.width && row.height">{{ row.width }}×{{ row.height }}</span>
                    <span v-if="row.deletedAt">到期 {{ expiry(row.deletedAt) }}</span>
                  </div>
                </div>
                <div class="flex items-center gap-2 shrink-0">
                  <button
                    v-if="row.previewUrl"
                    type="button"
                    class="btn-secondary shrink-0 text-sm py-1.5 px-3"
                    @click="previewAuditRow(row, group)"
                  >
                    预览
                  </button>
                  <button type="button" class="btn-secondary shrink-0 text-sm py-1.5 px-3" @click="recover(row, group)">
                    {{ group === 'trash' ? '恢复' : '重新送审' }}
                  </button>
                  <button
                    v-if="group === 'failed'"
                    type="button"
                    class="btn-primary shrink-0 text-sm py-1.5 px-3"
                    @click="recover(row, 'approve')"
                  >
                    人工放行
                  </button>
                </div>
              </li>
            </ul>
          </details>
          <div class="p-4 bg-gray-50 dark:bg-gray-800/50 rounded-lg">
            <div class="flex items-center justify-between mb-3">
              <h3 class="font-medium text-gray-900 dark:text-white">存储统计</h3>
              <button
                @click="refreshStats"
                class="text-sm text-blue-600 dark:text-blue-400 hover:underline flex items-center gap-1"
                :disabled="loadingStats"
              >
                <Icon v-if="loadingStats" name="heroicons:arrow-path" class="animate-spin h-4 w-4" />
                {{ loadingStats ? '刷新中...' : '刷新统计' }}
              </button>
            </div>
            <div class="grid grid-cols-2 sm:grid-cols-4 gap-4">
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">活跃媒体</p>
                <p class="text-xl font-semibold text-gray-900 dark:text-white">{{ stats.totalImages }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">公开媒体</p>
                <p class="text-xl font-semibold text-gray-900 dark:text-white">{{ stats.publicImages }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">私有媒体</p>
                <p class="text-xl font-semibold text-gray-900 dark:text-white">{{ stats.privateImages }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">图片</p>
                <p class="text-xl font-semibold text-gray-900 dark:text-white">{{ stats.imageCount }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">视频</p>
                <p class="text-xl font-semibold text-gray-900 dark:text-white">{{ stats.videoCount }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">活跃空间</p>
                <p class="text-xl font-semibold text-green-600 dark:text-green-400">{{ formatFileSize(stats.activeSize) }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">回收站</p>
                <p class="text-xl font-semibold text-orange-600 dark:text-orange-400">{{ formatFileSize(stats.deletedSize) }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">总占用</p>
                <p class="text-xl font-semibold text-gray-900 dark:text-white">{{ formatFileSize(stats.totalSize) }}</p>
              </div>
            </div>
          </div>
        </div>
      </div>

      <div class="card p-6">
        <div class="flex items-center gap-2 mb-4">
          <Icon name="heroicons:shield-exclamation" class="w-6 h-6 text-orange-500" />
          <h2 class="text-lg font-semibold text-gray-900 dark:text-white">内容安全</h2>
        </div>

        <div class="p-4 bg-gray-50 dark:bg-gray-800/50 rounded-lg mb-4">
          <div class="flex items-start justify-between">
            <div class="grid grid-cols-3 gap-4 flex-1">
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">检测图片总数</p>
                <p class="text-xl font-semibold text-blue-600 dark:text-blue-400">{{ stats.moderatedImagesCount || 0 }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">违规媒体总数</p>
                <p class="text-xl font-semibold text-red-600 dark:text-red-400">{{ stats.nsfwImagesCount || 0 }}</p>
              </div>
              <div>
                <p class="text-sm text-gray-500 dark:text-gray-400">违规率</p>
                <p class="text-xl font-semibold" :class="stats.nsfwRate > 10 ? 'text-red-600 dark:text-red-400' : 'text-gray-900 dark:text-white'">
                  {{ stats.nsfwRate || 0 }}%
                </p>
              </div>
            </div>
            <button
              @click="prepareCleanup('nsfw')"
              class="btn-danger ml-4"
              :disabled="stats.nsfwImagesCount === 0"
            >
              清空违规
            </button>
          </div>
          <p class="text-xs text-gray-400 dark:text-gray-500 mt-3">
            当前内容安全仅对图片生效，违规媒体会被禁止访问，可在下方列表中查看和管理
          </p>
        </div>

        <div class="border border-gray-200 dark:border-gray-700 rounded-lg">
          <div class="flex items-center justify-between p-4 border-b border-gray-200 dark:border-gray-700">
            <h3 class="font-medium text-gray-900 dark:text-white">违规媒体列表</h3>
            <button
              @click="fetchNsfwMedia(nsfwPagination.page)"
              class="text-sm text-blue-600 dark:text-blue-400 hover:underline flex items-center gap-1"
              :disabled="loadingNsfwMedia"
            >
              <Icon v-if="loadingNsfwMedia" name="heroicons:arrow-path" class="animate-spin h-4 w-4" />
              {{ loadingNsfwMedia ? '加载中...' : '刷新列表' }}
            </button>
          </div>

          <div class="max-h-96 overflow-y-auto">
            <div v-if="loadingNsfwMedia && nsfwMedia.length === 0" class="p-8 text-center text-gray-500 dark:text-gray-400">
              <Icon name="heroicons:arrow-path" class="animate-spin h-8 w-8 mx-auto mb-2" />
              <p>加载中...</p>
            </div>
            <div v-else-if="nsfwMedia.length === 0" class="p-8 text-center text-gray-500 dark:text-gray-400">
              <Icon name="heroicons:check-circle" class="h-12 w-12 mx-auto mb-2 text-green-500" />
              <p>暂无违规媒体</p>
            </div>
            <div v-else class="divide-y divide-gray-200 dark:divide-gray-700">
              <div
                v-for="item in nsfwMedia"
                :key="item.id"
                class="p-4 hover:bg-gray-50 dark:hover:bg-gray-800/50 transition-colors"
              >
                <div class="flex items-center justify-between gap-4">
                  <div class="flex-1 min-w-0">
                    <button
                      @click="previewNsfwMedia(item)"
                      class="text-sm font-medium text-blue-600 dark:text-blue-400 hover:underline truncate block text-left"
                      :title="item.originalName"
                    >
                      {{ item.originalName || item.filename }}
                    </button>
                    <div class="flex items-center gap-4 mt-1 text-xs text-gray-500 dark:text-gray-400 flex-wrap">
                      <span>{{ item.mediaType === 'video' ? '视频' : '图片' }}</span>
                      <span>{{ formatFileSize(item.size) }}</span>
                      <span v-if="item.width && item.height">{{ item.width }}x{{ item.height }}</span>
                      <span>{{ formatDateTime(item.uploadedAt) }}</span>
                      <span v-if="item.moderationScore" class="text-red-500">
                        风险分数: {{ (item.moderationScore * 100).toFixed(1) }}%
                      </span>
                    </div>
                  </div>
                  <div class="flex items-center gap-2 ml-4">
                    <span
                      v-if="item.isDeleted"
                      class="px-2 py-1 text-xs rounded-full bg-red-100 dark:bg-red-900/30 text-red-600 dark:text-red-400"
                    >
                      已删除
                    </span>
                    <span
                      v-else
                      class="px-2 py-1 text-xs rounded-full bg-orange-100 dark:bg-orange-900/30 text-orange-600 dark:text-orange-400"
                    >
                      违规
                    </span>
                  </div>
                </div>
              </div>
            </div>
          </div>

          <div v-if="nsfwPagination.totalPages > 1" class="p-4 border-t border-gray-200 dark:border-gray-700 flex items-center justify-between">
            <p class="text-sm text-gray-500 dark:text-gray-400">
              共 {{ nsfwPagination.total }} 个违规媒体项
            </p>
            <div class="flex items-center gap-2">
              <button
                @click="loadNsfwPage(nsfwPagination.page - 1)"
                :disabled="nsfwPagination.page <= 1"
                class="px-3 py-1 text-sm rounded border border-gray-300 dark:border-gray-600 disabled:opacity-50 disabled:cursor-not-allowed hover:bg-gray-100 dark:hover:bg-gray-800"
              >
                上一页
              </button>
              <span class="text-sm text-gray-600 dark:text-gray-400">
                {{ nsfwPagination.page }} / {{ nsfwPagination.totalPages }}
              </span>
              <button
                @click="loadNsfwPage(nsfwPagination.page + 1)"
                :disabled="nsfwPagination.page >= nsfwPagination.totalPages"
                class="px-3 py-1 text-sm rounded border border-gray-300 dark:border-gray-600 disabled:opacity-50 disabled:cursor-not-allowed hover:bg-gray-100 dark:hover:bg-gray-800"
              >
                下一页
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>

    <Modal
      :visible="showHardDeleteModal"
      title="清空回收站"
      confirm-text="确认清空"
      confirm-type="danger"
      @close="showHardDeleteModal = false"
      @confirm="purge('trash')"
    >
      <div class="space-y-3">
        <p class="text-gray-600 dark:text-gray-400">
          确定要清空回收站吗？
        </p>
        <div class="p-3 bg-red-50 dark:bg-red-900/20 rounded-lg">
          <p class="text-sm text-red-600 dark:text-red-400">
            <strong>警告：</strong>此操作将永久删除回收站中的 {{ snapshot.items.length }} 个媒体项（{{ snapshotSize }}），无法恢复！
          </p>
        </div>
      </div>
    </Modal>

    <Modal
      :visible="showNsfwPreviewModal"
      :title="previewingMedia?.originalName || '媒体预览'"
      :show-confirm="false"
      :show-cancel="false"
      @close="closeNsfwPreview"
    >
      <div class="space-y-4">
        <div v-if="previewMode === 'nsfw'" class="p-3 bg-red-50 dark:bg-red-900/20 rounded-lg">
          <p class="text-sm text-red-600 dark:text-red-400 flex items-center gap-2">
            <Icon name="heroicons:exclamation-triangle" class="w-5 h-5" />
            <span>该媒体被标记为违规</span>
          </p>
        </div>
        <div v-else-if="previewMode === 'failed'" class="p-3 bg-amber-50 dark:bg-amber-900/20 rounded-lg">
          <p class="text-sm text-amber-700 dark:text-amber-300 flex items-center gap-2">
            <Icon name="heroicons:exclamation-circle" class="w-5 h-5" />
            <span>该媒体审核失败或待人工决定，核对内容后再选择放行或重审</span>
          </p>
        </div>
        <div v-else-if="previewMode === 'trash'" class="p-3 bg-gray-100 dark:bg-gray-800 rounded-lg">
          <p class="text-sm text-gray-600 dark:text-gray-300">
            该媒体位于回收站中，可核对后决定是否恢复
          </p>
        </div>

        <div class="relative bg-gray-100 dark:bg-gray-800 rounded-lg overflow-hidden p-4 min-h-[120px] flex items-center justify-center">
          <video
            v-if="previewingMedia?.mediaType === 'video' && resolvedPreviewSrc"
            :src="resolvedPreviewSrc"
            class="max-w-full max-h-96 mx-auto object-contain"
            controls
            @error="handlePreviewError"
          ></video>
          <img
            v-else-if="previewingMedia && resolvedPreviewSrc"
            :src="resolvedPreviewSrc"
            :alt="previewingMedia.originalName"
            class="max-w-full max-h-96 mx-auto object-contain"
            @error="handlePreviewError"
          />
          <Loading v-else size="md" />
        </div>

        <div v-if="previewingMedia" class="text-sm text-gray-600 dark:text-gray-400 space-y-1">
          <p><strong>文件名：</strong>{{ previewingMedia.originalName || previewingMedia.filename }}</p>
          <p><strong>媒体类型：</strong>{{ previewingMedia.mediaType === 'video' ? '视频' : '图片' }}</p>
          <p v-if="previewingMedia.width && previewingMedia.height"><strong>尺寸：</strong>{{ previewingMedia.width }}x{{ previewingMedia.height }}</p>
          <p><strong>大小：</strong>{{ formatFileSize(previewingMedia.size) }}</p>
          <p v-if="previewingMedia.uploadedAt"><strong>上传时间：</strong>{{ formatDateTime(previewingMedia.uploadedAt) }}</p>
          <p v-if="previewingMedia.uploadedByType"><strong>上传方式：</strong>{{ previewingMedia.uploadedByType }}</p>
          <p v-if="previewingMedia.moderationScore">
            <strong>风险分数：</strong>
            <span class="text-red-600 dark:text-red-400">{{ (previewingMedia.moderationScore * 100).toFixed(1) }}%</span>
          </p>
          <p v-if="previewMode === 'nsfw'"><strong>状态：</strong>
            <span :class="previewingMedia.isDeleted ? 'text-red-600 dark:text-red-400' : 'text-orange-600 dark:text-orange-400'">
              {{ previewingMedia.isDeleted ? '已软删除' : '违规标记' }}
            </span>
          </p>
        </div>

        <div class="flex flex-wrap items-center justify-end gap-3 pt-2 border-t border-gray-200 dark:border-gray-700">
          <button
            type="button"
            @click="closeNsfwPreview"
            class="px-4 py-2 text-sm font-medium text-gray-700 dark:text-gray-300 bg-gray-100 dark:bg-gray-700 rounded-lg hover:bg-gray-200 dark:hover:bg-gray-600 transition-colors"
          >
            关闭
          </button>
          <button
            v-if="previewMode === 'nsfw'"
            type="button"
            @click="unmarkNsfwMedia"
            :disabled="unmarkingNsfw"
            class="px-4 py-2 text-sm font-medium text-white bg-green-600 rounded-lg hover:bg-green-700 disabled:opacity-50 disabled:cursor-not-allowed transition-colors flex items-center gap-2"
          >
            <Icon v-if="unmarkingNsfw" name="heroicons:arrow-path" class="animate-spin w-4 h-4" />
            <Icon v-else name="heroicons:check-circle" class="w-4 h-4" />
            {{ unmarkingNsfw ? '处理中...' : '标记为非违规' }}
          </button>
          <template v-else-if="previewMode === 'failed'">
            <button
              type="button"
              class="btn-secondary text-sm"
              @click="recoverFromPreview('failed')"
            >
              重新送审
            </button>
            <button
              type="button"
              class="btn-primary text-sm"
              @click="recoverFromPreview('approve')"
            >
              人工放行
            </button>
          </template>
          <button
            v-else-if="previewMode === 'trash'"
            type="button"
            class="btn-primary text-sm"
            @click="recoverFromPreview('trash')"
          >
            恢复文件
          </button>
        </div>
      </div>
    </Modal>

    <Modal
      :visible="showClearNsfwModal"
      title="清空违规媒体"
      confirm-text="确认清空"
      confirm-type="danger"
      @close="showClearNsfwModal = false"
      @confirm="purge('nsfw')"
    >
      <div class="space-y-3">
        <p class="text-gray-600 dark:text-gray-400">
          确定要清空所有违规媒体记录吗？
        </p>
        <div class="p-3 bg-red-50 dark:bg-red-900/20 rounded-lg">
          <p class="text-sm text-red-600 dark:text-red-400">
            <strong>警告：</strong>此操作将永久删除 {{ snapshot.items.length }} 个违规媒体项，无法恢复！
          </p>
        </div>
      </div>
    </Modal>
  </div>
</template>

<script setup>
import { notifyMediaChanges } from '~/composables/useMediaChanges'
import { ref, reactive, computed, onMounted } from 'vue'
import { useAuthStore } from '~/stores/auth'

import { useToastStore } from '~/stores/toast'
import { formatFileSize, formatDateTime } from '~/utils/format'

definePageMeta({
  middleware: 'auth',
  adminOnly: true
})

const authStore = useAuthStore()

const toastStore = useToastStore()

const showHardDeleteModal = ref(false)
const loadingStats = ref(false)
const loadingNsfwMedia = ref(false)
const nsfwMedia = ref([])
const nsfwPagination = reactive({
  page: 1,
  limit: 10,
  total: 0,
  totalPages: 0
})
const showNsfwPreviewModal = ref(false)
const previewingMedia = ref(null)
const previewMode = ref('nsfw') // 'nsfw' | 'failed' | 'trash'
// 违规媒体预览走 /api/images/preview（需要管理员凭证），<img> 带不了头：
// 统一经 useMediaSrc 用带凭证的 fetch 解析出可用的 Blob URL
const previewSrc = useMediaSrc(() => previewingMedia.value)
const resolvedPreviewSrc = computed(() => previewSrc.src.value || '')
const unmarkingNsfw = ref(false)
const showClearNsfwModal = ref(false)

const statsError = ref(null)
const stats = reactive({
  totalImages: 0,
  publicImages: 0,
  privateImages: 0,
  imageCount: 0,
  videoCount: 0,
  totalSize: 0,
  activeSize: 0,
  deletedSize: 0,
  deletedImagesCount: 0,
  moderatedImagesCount: 0,
  nsfwImagesCount: 0,
  nsfwRate: 0
})


const audit = reactive({ trash: [], failed: [] })
const snapshot = ref({ items: [] })
const snapshotSize = computed(() => formatFileSize(snapshot.value.items.reduce((n, m) => n + m.size, 0)))
const expiry = date => formatDateTime(new Date(Date.parse(date) + 30 * 86400000).toISOString())
const cleanupList = kind => $fetch('/api/settings/cleanup', { params: { kind }, headers: authStore.authHeader })
async function prepareCleanup(kind) {
  try {
    const result = await cleanupList(kind)
    if (!result.items.length) return toastStore.error('清单为空，请刷新')
    snapshot.value = result
    if (kind === 'trash') showHardDeleteModal.value = true
    else showClearNsfwModal.value = true
  } catch { toastStore.error('无法取得清单') }
}
async function recover(row, group) {
  const action = group === 'trash' ? 'restore' : (group === 'approve' ? 'approve' : 'retry')
  const tip = action === 'restore' ? '已恢复' : (action === 'approve' ? '已人工放行' : '已加入审核队列')
  try {
    await $fetch('/api/settings/recover', {
      method: 'POST', headers: authStore.authHeader, body: { id: row.id, action }
    })
    notifyMediaChanges()
    toastStore.success(tip)
    await fetchStats(true)
  } catch (e) { toastStore.error(e.data?.message || '操作失败') }
}
async function purge(kind) {
  try {
    const result = await $fetch(kind === 'trash' ? '/api/settings/hard-delete' : '/api/images/nsfw-clear', {
      method: 'POST', headers: authStore.authHeader, body: { revision: snapshot.value.revision }
    })
    notifyMediaChanges()
    if (result.data.errors.length) toastStore.error(result.message + '，请核对剩余项目')
    else toastStore.success(result.message)
  } catch (e) { toastStore.error(e.data?.message || '清空失败') }
  finally {
    showHardDeleteModal.value = false
    showClearNsfwModal.value = false
    await fetchStats(true)
    await fetchNsfwMedia()
  }
}

async function fetchStats(refresh = false) {
  loadingStats.value = true
  try {
    const response = await $fetch('/api/settings/stats', {
      params: refresh ? { refresh: 'true' } : {},
      headers: authStore.authHeader
    })

    if (response.success && response.data) {
      Object.assign(stats, response.data)
      const result = await cleanupList('trash')
      audit.trash = result.items
      audit.failed = result.failed
      statsError.value = null
      return true
    }
  } catch (error) {
    statsError.value = '统计加载失败，请刷新重试'
    console.error('获取统计数据失败:', error)
  } finally {
    loadingStats.value = false
  }
}

async function refreshStats() {
  if (await fetchStats(true)) toastStore.success('统计数据已刷新')
}

async function fetchNsfwMedia(page = 1) {
  loadingNsfwMedia.value = true
  try {
    const response = await $fetch('/api/images/nsfw', {
      params: {
        page,
        limit: nsfwPagination.limit
      },
      headers: authStore.authHeader
    })

    if (response.success && response.data) {
      nsfwMedia.value = response.data.media || []
      Object.assign(nsfwPagination, response.data.pagination)
    }
  } catch (error) {
    console.error('获取违规媒体列表失败:', error)
    toastStore.error('获取违规媒体列表失败')
  } finally {
    loadingNsfwMedia.value = false
  }
}

function loadNsfwPage(page) {
  if (page < 1 || page > nsfwPagination.totalPages) return
  fetchNsfwMedia(page)
}

function previewNsfwMedia(item) {
  previewMode.value = 'nsfw'
  previewingMedia.value = { ...item }
  showNsfwPreviewModal.value = true
}

function previewAuditRow(row, group) {
  previewMode.value = group
  previewingMedia.value = { ...row }
  showNsfwPreviewModal.value = true
}

async function recoverFromPreview(group) {
  if (!previewingMedia.value) return
  const target = previewingMedia.value
  closeNsfwPreview()
  await recover(target, group)
}

function closeNsfwPreview() {
  showNsfwPreviewModal.value = false
  previewingMedia.value = null
}

function handlePreviewError() {
  toastStore.error('媒体预览加载失败，文件可能已被删除')
}

async function unmarkNsfwMedia() {
  if (!previewingMedia.value) return

  unmarkingNsfw.value = true
  try {
    const response = await $fetch(`/api/images/${previewingMedia.value.id}/unmark-nsfw`, {
      method: 'PUT',
      headers: authStore.authHeader
    })

    if (response.success) {
      notifyMediaChanges()
      toastStore.success(response.message || '已取消违规标记')
      closeNsfwPreview()
      await fetchNsfwMedia(nsfwPagination.page)
      await fetchStats(true)
    } else {
      toastStore.error(response.message || '操作失败')
    }
  } catch (error) {
    console.error('取消违规标记失败:', error)
    toastStore.error(error?.data?.message || '取消违规标记失败')
  } finally {
    unmarkingNsfw.value = false
  }
}

onMounted(async () => {
  await fetchStats()
  await fetchNsfwMedia()
})
</script>
