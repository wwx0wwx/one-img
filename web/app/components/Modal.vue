<template>
  <Teleport to="body">
    <Transition name="viewer">
      <div
        v-if="visible"
        class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm p-4"
        @click="close"
      >
        <div
          role="dialog" aria-modal="true" class="card w-full max-w-md max-h-[90vh] overflow-y-auto p-6"
          @click.stop
        >
          <!-- 标题 -->
          <div class="flex items-center justify-between mb-4">
            <h3 class="text-lg font-semibold text-gray-900 dark:text-white">
              {{ title }}
            </h3>
            <button
              type="button"
              aria-label="关闭"
              @click="close"
              class="text-gray-500 hover:text-gray-700 dark:hover:text-gray-300 transition-colors"
            >
              <Icon name="heroicons:x-mark" class="w-5 h-5" />
            </button>
          </div>

          <!-- 内容 -->
          <div class="mb-6">
            <slot></slot>
          </div>

          <!-- 按钮 -->
          <div v-if="showCancel || showConfirm" class="flex justify-end gap-3">
            <button
              v-if="showCancel"
              @click="close"
              class="btn-secondary"
            >
              {{ cancelText }}
            </button>
            <button
              v-if="showConfirm"
              @click="handleConfirm"
              :class="confirmClass"
              :disabled="confirmDisabled || confirming"
            >
              {{ confirmText }}
            </button>
          </div>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>

<script setup>
import { ref } from 'vue'
import { useBodyScrollLock } from '~/composables/useBodyScrollLock'
const props = defineProps({
  onConfirm: Function,
  visible: {
    type: Boolean,
    default: false
  },
  title: {
    type: String,
    default: '提示'
  },
  showCancel: {
    type: Boolean,
    default: true
  },
  showConfirm: {
    type: Boolean,
    default: true
  },
  cancelText: {
    type: String,
    default: '取消'
  },
  confirmText: {
    type: String,
    default: '确定'
  },
  confirmType: {
    type: String,
    default: 'primary' // 'primary' | 'danger'
  },
  confirmDisabled: {
    type: Boolean,
    default: false
  }
})

const emit = defineEmits(['close'])
const confirming = ref(false)
useBodyScrollLock(() => props.visible)
async function handleConfirm() {
  if (confirming.value || props.confirmDisabled) return
  confirming.value = true
  try { await props.onConfirm?.() } finally { confirming.value = false }
}
const confirmClass = computed(() => props.confirmType === 'danger' ? 'btn-danger' : 'btn-primary')
function close() { if (!confirming.value) emit('close') }
function escape(e) { if (props.visible && e.key === 'Escape') close() }
onMounted(() => window.addEventListener('keydown', escape))
onUnmounted(() => window.removeEventListener('keydown', escape))
</script>
