<template>
  <div class="max-w-4xl mx-auto px-4 sm:px-6 lg:px-8 py-8">
    <h1 class="text-2xl font-bold text-gray-900 dark:text-white mb-8">系统设置</h1>

    <div class="space-y-6">
      <!-- 应用设置（仅管理员） -->
      <div v-if="authStore.isAdmin" class="card p-6">
        <h2 class="text-lg font-semibold text-gray-900 dark:text-white mb-4">应用设置</h2>

        <form @submit.prevent="saveAppSettings" class="space-y-4">
          <!-- 应用名称 -->
          <div>
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
              应用名称
            </label>
            <input
              v-model="appSettings.appName"
              type="text"
              class="input"
              placeholder="OneImg"
            />
          </div>

          <!-- 应用 Logo -->
          <div>
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
              应用 Logo URL
            </label>
            <input
              v-model="appSettings.appLogo"
              type="text"
              class="input"
              placeholder="留空则使用默认图标"
            />
            <p class="mt-1 text-xs text-gray-500 dark:text-gray-400">
              输入图片 URL，留空则显示内置默认 Logo
            </p>

            <!-- Logo 预览 -->
            <div class="mt-3 flex items-center gap-3">
              <span class="text-sm text-gray-600 dark:text-gray-400">预览：</span>
              <img
                :src="appSettings.appLogo || '/logo.png'"
                alt="Logo 预览"
                class="h-8 w-8 rounded-lg object-contain"
                @load="logoError = false"
                @error="logoError = true"
              />
              <span v-if="appSettings.appLogo && logoError" class="text-sm text-red-500">图片加载失败</span>
            </div>
          </div>

          <!-- 全局背景图片 -->
          <div>
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
              全局背景图片 URL
            </label>
            <input
              v-model="appSettings.backgroundUrl"
              type="text"
              class="input"
              placeholder="留空则使用默认背景"
            />
            <p class="mt-1 text-xs text-gray-500 dark:text-gray-400">
              输入图片 URL 作为全局背景，留空则使用默认背景
            </p>

            <!-- 背景图片预览 -->
            <div v-if="appSettings.backgroundUrl" class="mt-3">
              <span class="text-sm text-gray-600 dark:text-gray-400">预览：</span>
              <div class="mt-2 relative rounded-lg overflow-hidden h-32 w-full max-w-md">
                <img
                  :src="appSettings.backgroundUrl"
                  alt="背景预览"
                  class="w-full h-full object-cover"
                  @load="backgroundError = false"
                  @error="backgroundError = true"
                />
                <div
                  v-if="appSettings.backgroundBlur > 0"
                  class="absolute inset-0 backdrop-blur"
                  :style="{ backdropFilter: `blur(${appSettings.backgroundBlur}px)` }"
                ></div>
              </div>
              <span v-if="backgroundError" class="text-sm text-red-500">图片加载失败</span>
            </div>
          </div>

          <!-- 毛玻璃效果 -->
          <div>
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
              毛玻璃效果：{{ appSettings.backgroundBlur }}px
            </label>
            <input
              v-model.number="appSettings.backgroundBlur"
              type="range"
              min="0"
              max="20"
              step="1"
              class="w-full h-2 bg-gray-200 rounded-lg appearance-none cursor-pointer dark:bg-gray-700"
            />
            <div class="flex justify-between text-xs text-gray-500 dark:text-gray-400 mt-1">
              <span>0px (无模糊)</span>
              <span>20px (最大模糊)</span>
            </div>
          </div>

          <!-- 站点 URL -->
          <div>
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
              站点 URL(建议填写)
            </label>
            <input
              v-model="appSettings.siteUrl"
              type="text"
              class="input"
              placeholder="例如: https://example.com 或 http://127.0.0.1:8080"
            />
            <p class="mt-1 text-xs text-gray-500 dark:text-gray-400">
              用于分享和通知的完整链接，留空则自动使用请求时的 Host
            </p>
          </div>

          <div class="pt-4">
            <label class="block mb-4 text-sm">登录页求助方式（公开）
              <input class="input mt-2" v-model="appSettings.supportContact" placeholder="站长邮箱或其他联系方式" />
            </label>
            <NuxtLink to="/api?tab=users" class="mr-4 text-primary-600">管理用户</NuxtLink>
            <button type="submit" class="btn-primary" :disabled="savingApp || !settingsStore.appSettingsLoaded">
              {{ savingApp ? '保存中...' : (settingsStore.appSettingsLoaded ? '保存设置' : '配置未加载（已禁用保存）') }}
            </button>
          </div>
        </form>
      </div>

      <!-- 公告设置（仅管理员） -->
      <div v-if="authStore.isAdmin" class="card p-6">
        <h2 class="text-lg font-semibold text-gray-900 dark:text-white mb-4 flex items-center gap-2">
          <Icon name="heroicons:megaphone" class="w-5 h-5 text-primary-500" />
          公告设置
        </h2>

        <form @submit.prevent="saveAnnouncementSettings" class="space-y-4">
          <!-- 启用开关 -->
          <div class="flex items-center justify-between">
            <div>
              <label class="text-sm font-medium text-gray-700 dark:text-gray-300">启用公告</label>
              <p class="text-xs text-gray-500 dark:text-gray-400">开启后每次刷新页面都会显示公告</p>
            </div>
            <ToggleSwitch v-model="announcementSettings.enabled" />
          </div>

          <!-- 展示形式 -->
          <div v-if="announcementSettings.enabled">
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
              展示形式
            </label>
            <div class="flex gap-4">
              <label class="inline-flex items-center gap-2 cursor-pointer">
                <input
                  type="radio"
                  v-model="announcementSettings.displayType"
                  value="modal"
                  class="w-4 h-4 text-primary-600 border-gray-300 focus:ring-primary-500"
                />
                <span class="text-sm text-gray-700 dark:text-gray-300">弹窗提醒</span>
              </label>
              <label class="inline-flex items-center gap-2 cursor-pointer">
                <input
                  type="radio"
                  v-model="announcementSettings.displayType"
                  value="banner"
                  class="w-4 h-4 text-primary-600 border-gray-300 focus:ring-primary-500"
                />
                <span class="text-sm text-gray-700 dark:text-gray-300">顶部横幅</span>
              </label>
            </div>
            <p class="text-xs text-gray-500 dark:text-gray-400 mt-1">
              弹窗提醒：居中弹窗显示；顶部横幅：页面顶部显示，支持点击关闭
            </p>
          </div>

          <!-- 公告内容 -->
          <div v-if="announcementSettings.enabled">
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300 mb-2">
              公告内容
            </label>
            <textarea
              v-model="announcementSettings.content"
              rows="6"
              class="input w-full font-mono text-sm"
              placeholder="请输入公告内容，支持 HTML 语法，例如：&#10;<p>欢迎使用 <strong>OneImg</strong> 个人媒体床！</p>&#10;<p style='color: red;'>重要通知：系统将于今晚维护</p>"
            ></textarea>
            <p class="text-xs text-gray-500 dark:text-gray-400 mt-1">
              支持 HTML 语法，可使用标签如 &lt;p&gt;、&lt;strong&gt;、&lt;a&gt;、&lt;span style="..."&gt; 等
            </p>
          </div>

          <!-- 预览：仅展示服务端净化后保存的内容，避免渲染未经净化的原始输入 -->
          <button v-if="announcementSettings.enabled" type="button" class="btn-secondary" :disabled="savingAnnouncement" @click="previewAnnouncement">预览公告</button>
          <div v-if="announcementSettings.enabled && previewReady" class="space-y-2">
            <label class="block text-sm font-medium text-gray-700 dark:text-gray-300">
              预览效果（已过滤不支持的标签和属性）
            </label>
            <div class="p-4 bg-gray-50 dark:bg-gray-800/50 rounded-lg border border-gray-200 dark:border-gray-700">
              <div v-html="savedAnnouncementContent" class="text-sm text-gray-700 dark:text-gray-200 space-y-2 break-words [&_a]:underline [&_a]:text-primary-600 dark:[&_a]:text-primary-400"></div>
            </div>
            <p class="text-xs text-gray-400 dark:text-gray-500">仅点击保存并确认后才会发布</p>
          </div>

          <div class="pt-4 flex flex-wrap items-center gap-3">
            <button type="submit" class="btn-primary" :disabled="savingAnnouncement || !settingsStore.appSettingsLoaded || (announcementSettings.enabled && !previewReady)">
              {{ savingAnnouncement ? '保存中...' : '保存公告设置' }}
            </button>
            <span v-if="announcementSettings.enabled && !previewReady" class="text-xs text-amber-600 dark:text-amber-400">
              请先点击「预览公告」确认内容后再保存
            </span>
          </div>
        </form>
      </div>

      <!-- 公告发布确认弹窗 -->
      <Modal
        :visible="showPublishConfirm"
        title="确认发布公告"
        confirm-text="确认发布"
        @close="showPublishConfirm = false"
        @confirm="confirmSaveAnnouncement"
      >
        <p class="text-sm text-gray-600 dark:text-gray-300">将发布当前公告设置，确认继续？</p>
      </Modal>

      <!-- 账户设置 -->
      <div class="card p-6">
        <div class="flex flex-wrap items-center justify-between gap-2 mb-4">
          <h2 class="text-lg font-semibold text-gray-900 dark:text-white">账户设置</h2>
          <div class="text-sm text-gray-600 dark:text-gray-300 flex items-center gap-2">
            <span>当前账号：<strong class="text-gray-900 dark:text-white">{{ authStore.user?.username || '-' }}</strong></span>
            <span class="px-2 py-0.5 text-xs rounded bg-primary-100 dark:bg-primary-900/30 text-primary-600 dark:text-primary-400">
              {{ authStore.isAdmin ? '管理员' : '普通用户' }}
            </span>
          </div>
        </div>

        <div class="space-y-6">
          <!-- 修改用户名 -->
          <div>
            <h3 class="text-sm font-medium text-gray-700 dark:text-gray-300 mb-3">修改用户名</h3>
            <form @submit.prevent="updateUsername" class="flex gap-3">
              <input
                v-model="newUsername"
                type="text"
                class="input flex-1"
                placeholder="新用户名"
              />
              <button type="submit" class="btn-secondary" :disabled="savingUsername">
                {{ savingUsername ? '保存中...' : '修改' }}
              </button>
            </form>
          </div>

          <!-- 修改密码 -->
          <div>
            <h3 class="text-sm font-medium text-gray-700 dark:text-gray-300 mb-3" id="password">修改密码</h3>
            <form @submit.prevent="updatePassword" class="space-y-3">
              <input
                v-model="passwordForm.oldPassword"
                type="password"
                class="input"
                placeholder="当前密码"
              />
              <input
                v-model="passwordForm.newPassword"
                type="password"
                class="input"
                placeholder="新密码"
              />
              <input
                v-model="passwordForm.confirmPassword"
                type="password"
                class="input"
                placeholder="确认新密码"
              />
              <button type="submit" class="btn-secondary" :disabled="savingPassword">
                {{ savingPassword ? '保存中...' : '修改密码' }}
              </button>
            </form>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup>
import { ref, reactive, onMounted, computed, watch } from 'vue'
import { useAuthStore } from '~/stores/auth'
import { useSettingsStore } from '~/stores/settings'
import { useToastStore } from '~/stores/toast'

// 使用认证中间件
definePageMeta({
  middleware: 'auth'
})

const authStore = useAuthStore()
const settingsStore = useSettingsStore()
const toastStore = useToastStore()

// 应用设置
const appSettings = reactive({
  appName: 'OneImg',
  appLogo: '',
  backgroundUrl: '',
  backgroundBlur: 0,
  supportContact: '',
  siteUrl: ''
})
let originalSettings = {}
const logoError = ref(false)
const backgroundError = ref(false)
const savingApp = ref(false)
const showPublishConfirm = ref(false)
watch(() => appSettings.appLogo, () => { logoError.value = false })
watch(() => appSettings.backgroundUrl, () => { backgroundError.value = false })

// 公告设置
const announcementSettings = reactive({
  enabled: false,
  content: '',
  displayType: 'modal'  // 'modal' | 'banner'
})
const savingAnnouncement = ref(false)
// 服务端净化后保存的公告内容，用于安全预览
const savedAnnouncementContent = ref('')
const previewSource = ref(null)
const previewReady = computed(() => previewSource.value === announcementSettings.content && !!savedAnnouncementContent.value)
async function previewAnnouncement() {
  const content = announcementSettings.content
  try {
    const result = await $fetch('/api/settings/preview', {
      method: 'POST', headers: authStore.authHeader, body: { content }
    })
    if (announcementSettings.content !== content) return
    savedAnnouncementContent.value = result.content.trim()
    previewSource.value = content
    if (!previewReady.value) toastStore.error('请输入有效的公告内容')
  } catch {
    toastStore.error('预览失败，请重试')
  }
}

// 账户设置
const newUsername = ref('')
const savingUsername = ref(false)

const passwordForm = reactive({
  oldPassword: '',
  newPassword: '',
  confirmPassword: ''
})
const savingPassword = ref(false)

// 保存应用设置
async function saveAppSettings() {
  savingApp.value = true
  logoError.value = false
  backgroundError.value = false

  if (!settingsStore.appSettingsLoaded) {
    toastStore.error('应用设置未成功加载，已阻止保存（避免覆盖线上配置）')
    savingApp.value = false
    return
  }

  try {
    const changes = Object.fromEntries(Object.entries(appSettings).filter(([key, value]) => value !== originalSettings[key]))
    if (!Object.keys(changes).length) return toastStore.success('设置没有变化')
    const result = await settingsStore.saveAppSettings(changes)
    if (result.success) Object.assign(originalSettings, changes)

    if (result.success) {
      toastStore.success('设置已保存')
    } else {
      toastStore.error(result.message || '保存失败')
    }
  } catch (error) {
    toastStore.error('保存失败')
  } finally {
    savingApp.value = false
  }
}

// 保存公告设置（弹出统一 Modal 确认）
function saveAnnouncementSettings() {
  if (announcementSettings.enabled && !previewReady.value) return
  if (!settingsStore.appSettingsLoaded) return
  showPublishConfirm.value = true
}

async function confirmSaveAnnouncement() {
  showPublishConfirm.value = false
  savingAnnouncement.value = true

  try {
    const result = await settingsStore.saveAppSettings({
      announcement: {
        enabled: announcementSettings.enabled,
        content: announcementSettings.content,
        displayType: announcementSettings.displayType
      }
    })

    if (result.success) {
      toastStore.success('公告设置已保存')
      // 用服务端返回的净化内容刷新预览
      const saved = settingsStore.appSettings.announcement?.content ?? ''
      savedAnnouncementContent.value = saved
    } else {
      toastStore.error(result.message || '保存失败')
    }
  } catch (error) {
    toastStore.error('保存失败')
  } finally {
    savingAnnouncement.value = false
  }
}

// 修改用户名
async function updateUsername() {
  if (!newUsername.value.trim()) {
    toastStore.error('请输入新用户名')
    return
  }

  savingUsername.value = true

  try {
    const response = await $fetch('/api/admin/username', {
      method: 'PUT',
      body: { username: newUsername.value.trim() },
      headers: authStore.authHeader
    })

    if (response.success) {
      authStore.updateUsername(newUsername.value.trim(), response.data?.token)
      toastStore.success('用户名已更新')
      newUsername.value = ''
    } else {
      toastStore.error(response.message || '更新失败')
    }
  } catch (error) {
    toastStore.error(error.data?.message || '更新失败')
  } finally {
    savingUsername.value = false
  }
}

// 修改密码
async function updatePassword() {
  if (!passwordForm.oldPassword) {
    toastStore.error('请输入当前密码')
    return
  }
  if (!passwordForm.newPassword) {
    toastStore.error('请输入新密码')
    return
  }
  if (passwordForm.newPassword.length < 8) {
    toastStore.error('新密码至少需要 8 个字符')
    return
  }
  if (passwordForm.newPassword !== passwordForm.confirmPassword) {
    toastStore.error('两次输入的密码不一致')
    return
  }

  savingPassword.value = true

  try {
    const response = await $fetch('/api/admin/password', {
      method: 'PUT',
      body: {
        oldPassword: passwordForm.oldPassword,
        newPassword: passwordForm.newPassword
      },
      headers: authStore.authHeader
    })

    if (response.success) {
      toastStore.success('密码已更新（其他设备的登录已全部失效）')
      if (response.data?.token) {
        authStore.setToken(response.data.token)
        await authStore.verify()
        if (authStore.isAdmin) {
          await settingsStore.fetchAppSettings()
          appSettings.appName = settingsStore.appSettings.appName || 'OneImg'
          appSettings.appLogo = settingsStore.appSettings.appLogo || ''
          appSettings.backgroundUrl = settingsStore.appSettings.backgroundUrl || ''
          appSettings.backgroundBlur = settingsStore.appSettings.backgroundBlur || 0
          appSettings.supportContact = settingsStore.appSettings.supportContact || ''
          appSettings.siteUrl = settingsStore.appSettings.siteUrl || ''
          originalSettings = { ...appSettings }
        }
      }
      passwordForm.oldPassword = ''
      passwordForm.newPassword = ''
      passwordForm.confirmPassword = ''
    } else {
      toastStore.error(response.message || '更新失败')
    }
  } catch (error) {
    toastStore.error(error.data?.message || '更新失败')
  } finally {
    savingPassword.value = false
  }
}

// 初始化
onMounted(async () => {
  // 获取应用设置（authStore.init() 已在插件中调用）；仅管理员拉取，普通用户只用到账户设置
  if (authStore.isAdmin) {
    await settingsStore.fetchAppSettings()
  }

  // 同步到本地状态
  appSettings.appName = settingsStore.appSettings.appName || 'OneImg'
  appSettings.appLogo = settingsStore.appSettings.appLogo || ''
  appSettings.backgroundUrl = settingsStore.appSettings.backgroundUrl || ''
  appSettings.backgroundBlur = settingsStore.appSettings.backgroundBlur || 0
  appSettings.supportContact = settingsStore.appSettings.supportContact || ''
  appSettings.siteUrl = settingsStore.appSettings.siteUrl || ''

  originalSettings = { ...appSettings }

  // 同步公告设置
  const announcement = settingsStore.appSettings.announcement || {}
  announcementSettings.enabled = announcement.enabled || false
  announcementSettings.content = announcement.content || ''
  announcementSettings.displayType = announcement.displayType || 'modal'
  savedAnnouncementContent.value = announcement.content || ''
  previewSource.value = announcementSettings.content

  // 设置当前用户名
  newUsername.value = ''
})
</script>