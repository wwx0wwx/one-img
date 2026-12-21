<template>
  <Teleport to="body">
    <Transition name="viewer">
      <div
        v-if="visible"
        role="dialog"
        aria-modal="true"
        class="fixed inset-0 z-50 flex flex-col items-center justify-center bg-black/85 backdrop-blur-sm p-4"
        @click="close"
      >
        <!-- 顶部工具栏 -->
        <div class="absolute top-4 inset-x-4 flex items-center justify-between gap-2 z-20 pointer-events-none">
          <div class="flex flex-wrap items-center gap-2 pointer-events-auto" @click.stop>
            <button
              v-if="resolvedSrc || src"
              type="button"
              class="px-3 py-1.5 bg-white/10 hover:bg-white/20 backdrop-blur text-white text-sm rounded-lg flex items-center gap-1.5 transition-colors"
              title="复制链接"
              @click="copyLink('direct')"
            >
              <Icon name="heroicons:clipboard-document" class="w-4 h-4" />
              <span class="hidden sm:inline">{{ isRestricted ? '复制登录查看页' : '复制链接' }}</span>
            </button>
            <button
              v-if="media && (resolvedSrc || src)"
              type="button"
              class="px-3 py-1.5 bg-white/10 hover:bg-white/20 backdrop-blur text-white text-sm rounded-lg flex items-center gap-1.5 transition-colors"
              title="复制 Markdown"
              @click="copyLink('markdown')"
            >
              <Icon name="heroicons:code-bracket" class="w-4 h-4" />
              <span class="hidden sm:inline">Markdown</span>
            </button>
            <a
              v-if="originalUrl || resolvedSrc"
              :href="originalUrl || resolvedSrc"
              :download="downloadFilename"
              class="px-3 py-1.5 bg-white/10 hover:bg-white/20 backdrop-blur text-white text-sm rounded-lg flex items-center gap-1.5 transition-colors cursor-pointer"
              title="下载原文件"
              @click.prevent="handleDownload"
            >
              <Icon name="heroicons:arrow-down-tray" class="w-4 h-4" />
              <span class="hidden sm:inline">下载</span>
            </a>
            <a
              v-if="!isRestricted && (originalUrl || resolvedSrc)"
              :href="originalUrl || resolvedSrc"
              target="_blank"
              rel="noopener noreferrer"
              class="px-2.5 py-1.5 bg-white/10 hover:bg-white/20 backdrop-blur text-white text-sm rounded-lg flex items-center gap-1.5 transition-colors"
              title="新标签页打开"
            >
              <Icon name="heroicons:arrow-top-right-on-square" class="w-4 h-4" />
            </a>
          </div>

          <div class="flex items-center gap-3 pointer-events-auto" @click.stop>
            <span
              v-if="counterText"
              class="px-2.5 py-1 rounded-full bg-white/10 text-white/90 text-xs font-medium tabular-nums"
            >
              {{ counterText }}
            </span>
            <button
              type="button"
              aria-label="关闭"
              class="p-1.5 rounded-full bg-white/10 hover:bg-white/20 text-white/90 hover:text-white transition-colors"
              @click="close"
            >
              <Icon name="heroicons:x-mark" class="w-6 h-6" />
            </button>
          </div>
        </div>

        <!-- 上一项 / 下一项切换按钮 -->
        <button
          v-if="hasPrev"
          type="button"
          aria-label="上一项"
          title="上一项 (←)"
          class="absolute left-3 sm:left-5 top-1/2 -translate-y-1/2 z-20 p-2.5 rounded-full bg-white/10 hover:bg-white/25 backdrop-blur text-white transition-colors"
          @click.stop="emit('prev')"
        >
          <Icon name="heroicons:chevron-left" class="w-6 h-6" />
        </button>
        <button
          v-if="hasNext"
          type="button"
          aria-label="下一项"
          title="下一项 (→)"
          class="absolute right-3 sm:right-5 top-1/2 -translate-y-1/2 z-20 p-2.5 rounded-full bg-white/10 hover:bg-white/25 backdrop-blur text-white transition-colors"
          @click.stop="emit('next')"
        >
          <Icon name="heroicons:chevron-right" class="w-6 h-6" />
        </button>

        <!-- 视频信息放在媒体上方，避免遮挡原生播放进度条 -->
        <div
          v-if="info && mediaType === 'video'"
          class="mb-2 mt-12 max-w-[85vw] truncate bg-black/60 text-white/90 px-4 py-1.5 rounded-lg text-xs sm:text-sm"
          @click.stop
        >
          {{ info }}
        </div>

        <!-- 媒体内容 -->
        <div
          class="viewer-image max-w-[90vw] max-h-[82vh] transition-transform duration-300 flex items-center justify-center"
          @click.stop
        >
          <video
            v-if="mediaType === 'video'"
            :src="resolvedSrc"
            :poster="poster || ''"
            class="max-w-full max-h-[78vh] object-contain rounded-lg shadow-2xl bg-black"
            controls
            autoplay
          ></video>
          <img
            v-else
            :src="resolvedSrc"
            :alt="alt"
            class="max-w-full max-h-[82vh] object-contain rounded-lg shadow-2xl"
          />
        </div>

        <!-- 图片信息放在底部 -->
        <div
          v-if="info && mediaType !== 'video'"
          class="absolute bottom-4 left-1/2 -translate-x-1/2 max-w-[90vw] truncate bg-black/65 text-white px-4 py-2 rounded-lg text-xs sm:text-sm"
          @click.stop
        >
          {{ info }}
        </div>
      </div>
    </Transition>
  </Teleport>
</template>

<script setup>
import { computed, onMounted, onUnmounted } from 'vue'
import { useToastStore } from '~/stores/toast'
import { useSettingsStore } from '~/stores/settings'
import { useBodyScrollLock } from '~/composables/useBodyScrollLock'
import { formatMediaLink } from '../../shared/mediaLinks.js'
import { copyToClipboard } from '~/utils/clipboard'

const props = defineProps({
  visible: { type: Boolean, default: false },
  src: { type: String, default: '' },
  alt: { type: String, default: '' },
  info: { type: String, default: '' },
  mediaType: { type: String, default: 'image' },
  poster: { type: String, default: '' },
  media: { type: Object, default: null },
  hasPrev: { type: Boolean, default: false },
  hasNext: { type: Boolean, default: false },
  counterText: { type: String, default: '' }
})

const emit = defineEmits(['close', 'prev', 'next'])
useBodyScrollLock(() => props.visible)

const mediaSrc = useMediaSrc(() => props.media || { url: props.src })
const resolvedSrc = computed(() => (props.media ? mediaSrc.src.value : props.src))

const toast = useToastStore()
const settingsStore = useSettingsStore()
const isRestricted = computed(() => props.media?.visibility === 'private' || ['pending', 'failed'].includes(props.media?.moderationStatus))
const originalUrl = computed(() => props.media?.url || props.src || '')
const downloadFilename = computed(() => buildDownloadFilename(props.media, props.alt || 'media'))

async function handleDownload() {
  try {
    await downloadOriginalMedia(props.media, props.src, props.alt || 'media')
  } catch {
    toast.error('下载原文件失败')
  }
}

async function copyLink(format = 'direct') {
  const item = props.media
  const origin = settingsStore.appSettings.siteUrl || window.location.origin
  const text = item ? formatMediaLink(item, format, origin) : props.src
  try {
    await copyToClipboard(text)
    if (format === 'markdown') {
      toast.success('Markdown 链接已复制')
    } else {
      toast.success(isRestricted.value ? '已复制，仅本人及管理员登录后可查看' : '链接已复制')
    }
  } catch {
    toast.error('复制失败')
  }
}

const close = () => emit('close')

function handleKeydown(e) {
  if (!props.visible) return
  if (e.key === 'Escape') close()
  else if (e.key === 'ArrowLeft' && props.hasPrev) emit('prev')
  else if (e.key === 'ArrowRight' && props.hasNext) emit('next')
}

onMounted(() => window.addEventListener('keydown', handleKeydown))
onUnmounted(() => window.removeEventListener('keydown', handleKeydown))
</script>
