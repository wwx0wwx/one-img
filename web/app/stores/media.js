import { notifyMediaChanges } from '../composables/useMediaChanges'
import { defineStore } from 'pinia'
import { useAuthStore } from './auth'

export const useMediaStore = defineStore('media', {
  state: () => ({
    mediaItems: [],
    loading: false,
    error: null,
    // reset 请求被在途 loading 吞掉时记录，待在途完成后补偿执行
    pendingReset: false,
    pagination: {
      page: 1,
      limit: 20,
      total: 0,
      totalPages: 0
    },
    hasMore: true,
    selectedIds: []
  }),

  actions: {
    async fetchMedia(reset = false) {
      // 在途请求期间的 reset 不丢弃，记为 pending 补偿执行（B5）
      if (this.loading) {
        if (reset) this.pendingReset = true
        return
      }

      if (reset) {
        this.pagination.page = 1
        this.mediaItems = []
        this.hasMore = true
        this.selectedIds = []
      }

      if (!this.hasMore) return
      this.loading = true
      this.error = null

      try {
        const authStore = useAuthStore()
        const account = authStore.token
        const response = await $fetch('/api/images', {
          params: {
            page: this.pagination.page,
            limit: this.pagination.limit
          },
          headers: authStore.authHeader
        })

        if (account !== authStore.token) { this.pendingReset = true; return }
        if (response.success) {
          const items = response.data.media || []
          if (reset) {
            this.mediaItems = items
          } else {
            this.mediaItems.push(...items)
          }

          this.pagination = response.data.pagination
          this.hasMore = this.pagination.page < this.pagination.totalPages
        }
      } catch (error) {
        // 错误态显式化：空态与失败态在 UI 上区分（B6）
        this.error = error?.data?.message || '加载失败，请检查网络后重试'
        console.error('获取媒体列表失败:', error)
      } finally {
        this.loading = false
        // 补偿此前被吞掉的 reset
        if (this.pendingReset) {
          this.pendingReset = false
          this.fetchMedia(true)
        }
      }
    },

    async retry() {
      if (this.error) {
        this.error = null
        await this.fetchMedia(true)
      }
    },

    async loadMore() {
      if (!this.hasMore || this.loading) return
      // page 递增先暂存：请求失败回滚（否则该页数据永久缺失）
      const prevPage = this.pagination.page
      this.pagination.page = prevPage + 1
      await this.fetchMedia()
      if (this.error) {
        this.pagination.page = prevPage
      }
    },

    async deleteMedia(id) {
      const authStore = useAuthStore()

      try {
        const response = await $fetch(`/api/images/${id}`, {
          method: 'DELETE',
          headers: authStore.authHeader
        })

        if (response.success) {
          notifyMediaChanges()
          await this.fetchMedia(true)
          return { success: true }
        }

        return { success: false, message: response.message || '删除失败' }
      } catch (error) {
        return { success: false, message: error.data?.message || '删除失败，请稍后重试' }
      }
    },

    async batchDelete() {
      if (this.selectedIds.length === 0) return { success: false, message: '请选择要删除的媒体' }
      const authStore = useAuthStore()

      try {
        const response = await $fetch('/api/images/batch', {
          method: 'DELETE',
          body: { ids: this.selectedIds },
          headers: authStore.authHeader
        })

        if (response.success) {
          notifyMediaChanges()
          await this.fetchMedia(true)
          return {
            success: true,
            message: response.message,
            data: response.data
          }
        }

        return { success: false, message: response.message || '删除失败' }
      } catch (error) {
        return { success: false, message: error.data?.message || '批量删除失败' }
      }
    },

    toggleSelect(id) {
      const index = this.selectedIds.indexOf(id)
      if (index > -1) this.selectedIds.splice(index, 1)
      else this.selectedIds.push(id)
    },

    clearSelection() {
      this.selectedIds = []
    },

    toggleSelectAll(targetIds = null) {
      if (Array.isArray(targetIds)) {
        const allSelected = targetIds.length > 0 && targetIds.every(id => this.selectedIds.includes(id))
        if (allSelected) {
          const drop = new Set(targetIds)
          this.selectedIds = this.selectedIds.filter(id => !drop.has(id))
        } else {
          this.selectedIds = [...new Set([...this.selectedIds, ...targetIds])]
        }
        return
      }
      if (this.selectedIds.length === this.mediaItems.length) {
        this.selectedIds = []
      } else {
        this.selectedIds = this.mediaItems.map(item => item.id)
      }
    },

    keepOnlySelection(allowedIds = []) {
      const keep = new Set(allowedIds)
      this.selectedIds = this.selectedIds.filter(id => keep.has(id))
    }
  },

  getters: {
    isAllSelected: (state) => state.mediaItems.length > 0 && state.selectedIds.length === state.mediaItems.length,
    hasSelection: (state) => state.selectedIds.length > 0,
    selectedItems: (state) => state.mediaItems.filter(item => state.selectedIds.includes(item.id))
  }
})
