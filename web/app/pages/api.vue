<template>
  <div class="max-w-4xl mx-auto px-4 sm:px-6 lg:px-8 py-8">
    <h1 class="text-2xl font-bold text-gray-900 dark:text-white mb-8">API 管理</h1>

    <div class="flex flex-wrap border-b border-gray-200 dark:border-gray-700 mb-6">
      <button
        v-for="tab in tabs"
        :key="tab.id"
        @click="selectTab(tab.id)"
        class="px-4 py-3 text-sm font-medium border-b-2 -mb-px transition-colors"
        :class="activeTab === tab.id
          ? 'border-primary-500 text-primary-600 dark:text-primary-400'
          : 'border-transparent text-gray-500 hover:text-gray-700 dark:hover:text-gray-300'"
      >
        {{ tab.label }}
      </button>
    </div>

    <div v-show="activeTab === 'public'" class="space-y-6">
      <AdminMediaPolicyPanel />
    </div>

    <div v-show="activeTab === 'private'" class="space-y-6">
      <AdminApiKeysPanel />
    </div>

    <div v-show="activeTab === 'users'" class="space-y-6">
      <AdminUsersPanel />
    </div>

    <div v-show="activeTab === 'blacklist'" class="space-y-6">
      <AdminBlacklistPanel />
    </div>

    <div v-show="activeTab === 'docs'" class="space-y-4">
      <AdminApiDocsPanel />
    </div>
  </div>
</template>

<script setup>
import { ref, watch } from 'vue'

definePageMeta({
  middleware: 'auth',
  adminOnly: true
})

const tabs = [
  { id: 'public', label: '上传策略' },
  { id: 'private', label: 'API Key' },
  { id: 'users', label: '用户管理' },
  { id: 'blacklist', label: '黑名单' },
  { id: 'docs', label: 'API文档' }
]
const validIds = new Set(tabs.map(t => t.id))
const route = useRoute()
const router = useRouter()
const activeTab = ref(validIds.has(route.query.tab) ? route.query.tab : 'public')

function selectTab(id) {
  activeTab.value = id
  router.replace({ query: { ...route.query, tab: id === 'public' ? undefined : id } })
}

watch(() => route.query.tab, (tab) => {
  activeTab.value = validIds.has(tab) ? tab : 'public'
})
</script>
