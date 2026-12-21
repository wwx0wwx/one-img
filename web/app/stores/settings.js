import { defineStore } from 'pinia'
import { useAuthStore } from './auth'

export const useSettingsStore = defineStore('settings', {
  state: () => ({
    appSettings: {
      appName: 'OneImg',
      appLogo: '',
      backgroundUrl: '',
      backgroundBlur: 0,
      siteUrl: '',
      appDescription: 'OneImg 是一个面向个人使用的媒体床，统一管理图片与视频。',
      deletedImagesCount: 0,
      announcement: {
        enabled: false,
        content: '',
        displayType: 'modal'
      }
    },
    appSettingsLoaded: false,
    apiKeys: [],
    loading: false
  }),

  actions: {
    async fetchPublicAppSettings() {
      try {
        const response = await $fetch('/api/settings/public')

        if (response.success) {
          this.appSettings.supportContact = response.data.supportContact
          this.appSettings.appName = response.data.appName
          this.appSettings.appLogo = response.data.appLogo
          this.appSettings.backgroundUrl = response.data.backgroundUrl
          this.appSettings.backgroundBlur = response.data.backgroundBlur
          this.appSettings.announcement = response.data.announcement || {
            enabled: false,
            content: '',
            displayType: 'modal'
          }
        }
      } catch (error) {
        console.error('获取公共应用设置失败:', error)
      }
    },

    async fetchAppSettings() {
      const authStore = useAuthStore()

      try {
        const response = await $fetch('/api/settings', {
          headers: authStore.authHeader
        })

        if (response.success) {
          this.appSettings = response.data
          this.appSettingsLoaded = true
        }
      } catch (error) {
        // 失败标记：settings 页据此禁用保存（防止默认值覆盖线上配置）
        this.appSettingsLoaded = false
        console.error('获取应用设置失败:', error)
      }
    },

    async saveAppSettings(settings) {
      const authStore = useAuthStore()

      try {
        const response = await $fetch('/api/settings', {
          method: 'PUT',
          body: settings,
          headers: authStore.authHeader
        })

        if (response.success) {
          this.appSettings = { ...this.appSettings, ...response.data }
          return { success: true }
        }

        return { success: false, message: response.message }
      } catch (error) {
        return { success: false, message: error.data?.message || '保存失败' }
      }
    },


    async fetchUsers() {
      const authStore = useAuthStore()
      try {
        const response = await $fetch('/api/users', {
          headers: authStore.authHeader
        })
        return response.success ? response.data : []
      } catch (error) {
        console.error('获取用户列表失败:', error)
        return []
      }
    },

    async createUser(payload) {
      const authStore = useAuthStore()
      try {
        const response = await $fetch('/api/users', {
          method: 'POST',
          body: payload,
          headers: authStore.authHeader
        })
        return response.success ? { success: true, data: response.data } : { success: false, message: response.message }
      } catch (error) {
        return { success: false, message: error.data?.message || '创建失败' }
      }
    },

    async updateUser(id, payload) {
      const authStore = useAuthStore()
      try {
        const response = await $fetch(`/api/users/${id}`, {
          method: 'PUT',
          body: payload,
          headers: authStore.authHeader
        })
        return response.success ? { success: true, data: response.data } : { success: false, message: response.message }
      } catch (error) {
        return { success: false, message: error.data?.message || '更新失败' }
      }
    },

    async fetchApiKeys() {
      const authStore = useAuthStore()

      try {
        const response = await $fetch('/api/apikeys', {
          headers: authStore.authHeader
        })

        if (response.success) {
          this.apiKeys = response.data
        }
      } catch (error) {
        console.error('获取 API Key 列表失败:', error)
      }
    },

    async createApiKey(payload) {
      const authStore = useAuthStore()

      try {
        const response = await $fetch('/api/apikeys', {
          method: 'POST',
          body: payload,
          headers: authStore.authHeader
        })

        if (response.success) {
          this.apiKeys.push({ ...response.data, key: response.data.keyPrefix ? `${response.data.keyPrefix}****` : '****' })
          return { success: true, data: response.data }
        }

        return { success: false, message: response.message }
      } catch (error) {
        return { success: false, message: error.data?.message || '创建失败' }
      }
    },

    async updateApiKey(id, data) {
      const authStore = useAuthStore()

      try {
        const response = await $fetch(`/api/apikeys/${id}`, {
          method: 'PUT',
          body: data,
          headers: authStore.authHeader
        })

        if (response.success) {
          const index = this.apiKeys.findIndex(k => k.id === id)
          if (index > -1) {
            this.apiKeys[index] = { ...response.data, key: response.data.keyPrefix ? `${response.data.keyPrefix}****` : '****' }
          }
          return { success: true, data: response.data }
        }

        return { success: false, message: response.message }
      } catch (error) {
        return { success: false, message: error.data?.message || '更新失败' }
      }
    },

    async deleteApiKey(id) {
      const authStore = useAuthStore()

      try {
        const response = await $fetch(`/api/apikeys/${id}`, {
          method: 'DELETE',
          headers: authStore.authHeader
        })

        if (response.success) {
          this.apiKeys = this.apiKeys.filter(k => k.id !== id)
          return { success: true }
        }

        return { success: false, message: response.message }
      } catch (error) {
        return { success: false, message: error.data?.message || '删除失败' }
      }
    }
  }
})
