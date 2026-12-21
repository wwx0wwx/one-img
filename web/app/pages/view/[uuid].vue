<template>
  <article class="p-4 sm:p-6 max-w-5xl mx-auto space-y-5">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <NuxtLink
        to="/"
        class="inline-flex items-center gap-1.5 text-sm text-gray-600 dark:text-gray-300 hover:text-primary-600 dark:hover:text-primary-400 transition-colors"
      >
        <Icon name="heroicons:arrow-uturn-left" class="w-4 h-4" />
        返回首页
      </NuxtLink>
      <a
        v-if="media && (media.url || src)"
        :href="media.url || src"
        :download="downloadFilename"
        class="btn-secondary text-sm inline-flex items-center gap-1.5 py-1.5 px-3 cursor-pointer"
        @click.prevent="handleDownload"
      >
        <Icon name="heroicons:arrow-down-tray" class="w-4 h-4" />
        下载原文件
      </a>
    </div>

    <div v-if="loading" class="card p-12 flex flex-col items-center justify-center gap-3">
      <Loading size="lg" />
      <p class="text-sm text-gray-500 dark:text-gray-400">正在加载媒体…</p>
    </div>

    <template v-else-if="media">
      <div class="text-center space-y-2">
        <h1 class="text-lg sm:text-xl font-semibold text-gray-900 dark:text-white break-all">
          {{ media.originalName || media.filename }}
        </h1>
        <div class="flex flex-wrap items-center justify-center gap-2 text-xs text-gray-500 dark:text-gray-400">
          <span
            class="px-2 py-0.5 rounded-full font-medium"
            :class="['pending', 'failed'].includes(media.moderationStatus)
              ? 'bg-amber-100 dark:bg-amber-900/30 text-amber-700 dark:text-amber-300'
              : (media.visibility === 'private'
                ? 'bg-slate-100 dark:bg-slate-700 text-slate-600 dark:text-slate-300'
                : 'bg-emerald-100 dark:bg-emerald-900/30 text-emerald-700 dark:text-emerald-300')"
          >
            {{ ['pending', 'failed'].includes(media.moderationStatus) ? '等待审核，尚未公开' : (media.visibility === 'private' ? '仅本人及管理员可见' : '公开媒体') }}
          </span>
          <span>{{ media.mediaType === 'video' ? '视频' : '图片' }}</span>
          <span v-if="media.width && media.height">{{ media.width }}×{{ media.height }}</span>
          <span v-if="media.size">{{ formatFileSize(media.size) }}</span>
        </div>
      </div>

      <div class="card p-3 sm:p-4 flex items-center justify-center min-h-[200px] bg-gray-50 dark:bg-gray-900/50">
        <video
          v-if="media.mediaType === 'video' && src"
          :src="src"
          controls
          class="max-w-full max-h-[75vh] mx-auto rounded-lg bg-black"
        />
        <img
          v-else-if="src"
          :src="src"
          class="mx-auto max-h-[75vh] rounded-lg object-contain"
          :alt="media.originalName || media.filename"
        />
        <Loading v-else-if="!error" size="md" />
        <p v-if="error" class="text-sm text-red-500">加载失败，请刷新页面</p>
      </div>
    </template>

    <div v-else class="card text-center space-y-4 py-12 px-6">
      <p class="text-gray-600 dark:text-gray-300">{{ message }}</p>
      <NuxtLink
        v-if="needsLogin"
        :to="`/login?redirect=${encodeURIComponent(route.fullPath)}`"
        class="btn-primary inline-flex items-center"
      >
        前往登录查看
      </NuxtLink>
    </div>
  </article>
</template>
<script setup>
import { useMediaChanges } from '~/composables/useMediaChanges'
import { useAuthStore } from '~/stores/auth'
import { useToastStore } from '~/stores/toast'
import { formatFileSize } from '~/utils/format'

const route = useRoute()
const auth = useAuthStore()
const toast = useToastStore()
const media = ref(null)
const loading = ref(true)
const message = ref('正在加载…')
const needsLogin = ref(false)
const { src, error } = useMediaSrc(() => media.value)
const downloadFilename = computed(() => buildDownloadFilename(media.value, 'media'))

async function handleDownload() {
  try {
    await downloadOriginalMedia(media.value, src.value, 'media')
  } catch {
    toast.error('下载原文件失败')
  }
}

async function loadMedia() {
  loading.value = true
  media.value = null
  needsLogin.value = false
  message.value = '正在加载…'
  try {
    media.value = await $fetch('/api/media/' + encodeURIComponent(route.params.uuid), { headers: auth.authHeader })
  } catch (err) {
    const status = err?.statusCode || err?.response?.status
    if ((status === 401 || status === 403) && !auth.isAuthenticated) {
      needsLogin.value = true
      message.value = '该媒体为私有或待审核内容，请先登录有权限的账号'
    } else if (status === 403) {
      message.value = '当前账号无权查看该媒体'
    } else {
      message.value = '媒体不存在或已删除'
    }
  } finally {
    loading.value = false
  }
}

onMounted(loadMedia)
useMediaChanges(loadMedia)
</script>
