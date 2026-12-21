<template>
  <div class="max-w-4xl mx-auto px-4 sm:px-6 lg:px-8 py-8">
    <h1 class="text-2xl font-bold text-gray-900 dark:text-white mb-8">关于</h1>

    <div class="space-y-6">
      <div class="card p-6">
        <h2 class="text-lg font-semibold text-gray-900 dark:text-white mb-4 flex items-center gap-2">
          <Icon name="heroicons:photo" class="w-5 h-5 text-primary-500" />
          使用说明
        </h2>
        <div class="space-y-4 text-sm text-gray-600 dark:text-gray-300">
          <p>这里是面向个人与小团队自用的图片与视频托管站点，支持上传、在线预览与生成分享链接。</p>
          <div class="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-2">
            <div class="p-3 rounded-lg bg-gray-50 dark:bg-gray-800/50">
              <p class="font-medium text-gray-900 dark:text-white">公开与私有分享</p>
              <p class="mt-1">公开媒体可直接复制链接分享；私有媒体请复制「查看页」链接，仅本人及管理员登录后可打开。</p>
            </div>
            <div class="p-3 rounded-lg bg-gray-50 dark:bg-gray-800/50">
              <p class="font-medium text-gray-900 dark:text-white">误删恢复</p>
              <p class="mt-1">误删的文件会在回收站保留 30 天，可联系管理员在统计页恢复；清空后无法找回。</p>
            </div>
            <div class="p-3 rounded-lg bg-gray-50 dark:bg-gray-800/50">
              <p class="font-medium text-gray-900 dark:text-white">上传方式</p>
              <p class="mt-1">支持点击、拖拽、粘贴本地文件以及通过 URL 批量导入；是否允许访客上传由管理员决定。</p>
            </div>
            <div class="p-3 rounded-lg bg-gray-50 dark:bg-gray-800/50">
              <p class="font-medium text-gray-900 dark:text-white">账号说明</p>
              <p class="mt-1">站点不开放公开注册，如需账号或重置密码请联系站点管理员。</p>
            </div>
          </div>
        </div>
      </div>

      <div class="card p-6">
        <h2 class="text-lg font-semibold text-gray-900 dark:text-white mb-2 flex items-center gap-2">
          <Icon name="heroicons:information-circle" class="w-5 h-5 text-primary-500" />
          项目信息
        </h2>
        <p class="text-sm text-gray-500 dark:text-gray-400">
          由 OneImg 驱动（Apache License 2.0）。内容安全审核仅针对图片生效，视频仅提供基础上传与分段播放能力。
        </p>
      </div>
    </div>
  </div>
</template>

<script setup>
definePageMeta({
  title: '关于'
})
</script>
