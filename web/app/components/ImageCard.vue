<template>
  <div
    class="group relative overflow-hidden cursor-pointer rounded-xl transition-shadow duration-300"
    :class="[
      imageLoaded ? 'card-loaded hover:shadow-lg' : '',
      { 'ring-2 ring-primary-500': selected },
      { 'ring-2 ring-red-500': image.isNsfw }
    ]"
    @contextmenu.prevent="handleContextMenu"
  >
    <!-- NSFW 标记 (管理员可见) -->
    <div
      v-if="image.isNsfw && selectable"
      class="absolute top-2 left-2 z-20 px-2 py-1 bg-red-500 text-white text-xs font-bold rounded flex items-center gap-1"
    >
      <Icon name="heroicons:exclamation-triangle" class="w-3 h-3" />
      违规
    </div>

    <!-- 已删除标记 (管理员可见) -->
    <div
      v-if="image.isDeleted && selectable"
      class="absolute top-2 right-10 z-20 px-2 py-1 bg-gray-500 text-white text-xs font-bold rounded"
    >
      已删除
    </div>

    <!-- 选择框 -->
    <div
      v-if="selectable && imageLoaded && !image.isNsfw"
      class="absolute top-2 left-2 z-10"
      @click.stop="$emit('select')"
    >
      <div
        class="w-6 h-6 rounded-md border-2 flex items-center justify-center transition-all duration-200"
        :class="selected
          ? 'bg-primary-500 border-primary-500'
          : 'bg-white/80 dark:bg-gray-800/80 border-gray-300 dark:border-gray-600 hover:border-primary-400'"
      >
        <Icon
          v-if="selected"
          name="heroicons:check-solid"
          class="w-4 h-4 text-white"
        />
      </div>
    </div>

    <!-- 媒体内容 -->
    <div
      class="relative bg-gray-100 dark:bg-gray-800 rounded-xl overflow-hidden"
      :style="{ paddingBottom: aspectRatioPadding }"
      @click="handleImageClick"
    >
      <video
        v-if="isVideo && mediaSrc.src.value"
        :src="mediaSrc.src.value"
        :poster="image.poster || undefined"
        class="absolute inset-0 w-full h-full object-cover transition-all duration-500 ease-out group-hover:scale-105"
        :class="imageLoaded ? 'opacity-100' : 'opacity-0'"
        preload="metadata"
        muted
        playsinline
        @loadeddata="onImageLoad"
        @error="onImageError"
      ></video>
      <!-- 图片元素 - 使用 CSS 过渡实现淡入 -->
      <img
        v-else-if="mediaSrc.src.value"
        :src="mediaSrc.src.value"
        :alt="image.filename"
        class="absolute inset-0 w-full h-full object-cover transition-all duration-500 ease-out group-hover:scale-105"
        :class="imageLoaded ? 'opacity-100' : 'opacity-0'"
        loading="lazy"
        @load="onImageLoad"
        @error="onImageError"
      />

      <!-- 加载占位 - 骨架屏效果 -->
      <div
        class="absolute inset-0 transition-opacity duration-300"
        :class="imageLoaded ? 'opacity-0 pointer-events-none' : 'opacity-100'"
      >
        <div class="skeleton-shimmer absolute inset-0"></div>
      </div>

      <!-- 加载失败 - 显示裂开的图片图标 -->
      <div
        v-if="imageError || mediaSrc.error.value"
        class="absolute inset-0 bg-gray-200 dark:bg-gray-700 flex flex-col items-center justify-center gap-2"
      >
        <Icon name="heroicons:photo" class="w-12 h-12 text-gray-400 dark:text-gray-500" />
        <span class="text-xs text-gray-400">加载失败</span>
      </div>
    </div>

    <!-- 悬浮信息栏（移动端默认柔和显示，桌面端悬停显示；右侧预留菜单按钮宽度） -->
    <div
      class="absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/75 via-black/35 to-transparent p-3 pr-12 opacity-100 sm:opacity-0 sm:group-hover:opacity-100 transition-opacity duration-300 pointer-events-none"
    >
      <!-- 图片信息 -->
      <div class="text-white text-xs truncate" :title="image.originalName || image.filename">
        {{ image.originalName || image.filename }}
      </div>
      <div class="text-white/75 text-xs mt-0.5">
        <span v-if="image.width && image.height">{{ image.width }}×{{ image.height }} · </span>{{ formatFileSize(image.size) }}
      </div>
    </div>

    <!-- 媒体状态与格式标签（合并审核状态，按可见性/状态分色，消除左下角重复徽章） -->
    <div
      class="absolute top-2 right-2 px-1.5 py-0.5 text-white text-xs rounded font-medium flex items-center gap-1 backdrop-blur-sm shadow-sm"
      :class="[
        badgeColorClass,
        { 'right-20': image.isDeleted && selectable }
      ]"
    >
      <Icon v-if="image.moderationStatus === 'pending' || image.moderationStatus === 'processing'" name="heroicons:arrow-path" class="w-3 h-3 animate-spin" />
      <Icon v-else-if="image.moderationStatus === 'failed'" name="heroicons:exclamation-circle" class="w-3 h-3" />
      <Icon v-else-if="isVideo" name="heroicons:play" class="w-3 h-3" />
      {{ badgeStatusLabel }} · {{ isVideo ? (image.format || 'video').toUpperCase() : (image.isWebp ? 'WEBP' : (image.format || 'IMG').toUpperCase()) }}
    </div>

    <button
      type="button"
      class="absolute z-10 bottom-2 right-2 px-2 py-0.5 rounded bg-black/60 hover:bg-black/80 text-white text-xs transition-colors"
      aria-label="更多操作"
      @click.stop="handleContextMenu"
    >•••</button>
  </div>
</template>

<script setup>
import { ref, computed } from 'vue'
import { formatFileSize } from '~/utils/format'
import { useMediaStore } from '~/stores/media'

const props = defineProps({
  image: {
    type: Object,
    required: true
  },
  selected: {
    type: Boolean,
    default: false
  },
  selectable: {
    type: Boolean,
    default: false
  }
})

const emit = defineEmits(['click', 'select', 'delete', 'contextmenu'])

const mediaStore = useMediaStore()

const isVideo = computed(() => props.image.mediaType === 'video')

const badgeStatusLabel = computed(() => {
  if (props.image.moderationStatus === 'failed') return '审核失败'
  if (props.image.moderationStatus === 'pending') return '待审核'
  if (props.image.moderationStatus === 'processing') return '审核中'
  return props.image.visibility === 'private' ? '私有' : '公开'
})

const badgeColorClass = computed(() => {
  if (props.image.moderationStatus === 'failed') return 'bg-red-600/90'
  if (props.image.moderationStatus === 'pending' || props.image.moderationStatus === 'processing') return 'bg-amber-500/90'
  if (props.image.visibility === 'private') return 'bg-slate-700/90'
  return isVideo.value ? 'bg-purple-600/90' : 'bg-emerald-600/90'
})

// 私有媒体直链需要 Bearer 头，<img> 标签带不了：改用带凭证的 fetch + Blob URL
const mediaSrc = useMediaSrc(() => props.image)

// 媒体加载状态
const imageLoaded = ref(false)
const imageError = ref(false)

// 计算图片宽高比的 padding（钳制在 45%–180%，避免超长截图撑坏瀑布流列高）
const aspectRatioPadding = computed(() => {
  if (props.image.width && props.image.height) {
    const ratio = (props.image.height / props.image.width) * 100
    const clamped = Math.min(180, Math.max(45, ratio))
    return `${clamped.toFixed(2)}%`
  }
  if (isVideo.value) {
    return '56.25%'
  }
  // 默认 4:3 比例
  return '75%'
})

function onImageLoad() {
  imageLoaded.value = true
  // 私有媒体经凭证解析后 src 从空变为 blob：中途可能触发过一次 error，
  // 最终加载成功时必须清掉错误标记，否则"加载失败"遮罩永久残留
  imageError.value = false
}

function onImageError() {
  imageLoaded.value = true
  imageError.value = true
}

// 处理右键/更多操作菜单（兼容键盘 Enter/Space 激活时 clientX/clientY 为 0 的情况）
function handleContextMenu(event) {
  let coords = event
  if (event && event.clientX === 0 && event.clientY === 0 && event.currentTarget?.getBoundingClientRect) {
    const rect = event.currentTarget.getBoundingClientRect()
    coords = { clientX: rect.left, clientY: rect.bottom }
  }
  emit('contextmenu', coords, props.image)
}

// 处理图片点击
function handleImageClick() {
  // 如果有选中的图片且当前可选择，则切换选中状态而不是打开查看器
  if (props.selectable && mediaStore.hasSelection) {
    emit('select')
  } else {
    emit('click')
  }
}
</script>

<style scoped>
.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.15s ease;
}

.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}

/* 卡片加载完成后的样式 */
.card-loaded {
  @apply bg-white dark:bg-gray-800 shadow-sm border border-gray-200 dark:border-gray-700;
}

/* 骨架屏闪烁效果 */
.skeleton-shimmer {
  background: linear-gradient(
    90deg,
    transparent 0%,
    rgba(255, 255, 255, 0.4) 50%,
    transparent 100%
  );
  background-size: 200% 100%;
  animation: shimmer 1.2s ease-in-out infinite;
}

.dark .skeleton-shimmer {
  background: linear-gradient(
    90deg,
    transparent 0%,
    rgba(255, 255, 255, 0.08) 50%,
    transparent 100%
  );
  background-size: 200% 100%;
}

@keyframes shimmer {
  0% {
    background-position: -200% 0;
  }
  100% {
    background-position: 200% 0;
  }
}
</style>