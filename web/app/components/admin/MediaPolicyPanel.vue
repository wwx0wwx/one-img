<template>
  <section class="card p-6">
    <div v-if="error" role="alert">{{ error }} <button class="btn-secondary" @click="load">重新加载</button></div>
    <p v-else-if="!form">正在加载上传策略…</p>
    <form v-else @submit.prevent="save" class="space-y-6">
      <h2 class="text-lg font-semibold">全站上传策略</h2>
      <fieldset class="space-y-3" :disabled="saving">
        <legend>允许的格式</legend>
        <div class="flex flex-wrap gap-3">
          <label v-for="format in MEDIA_FORMATS" :key="format" class="uppercase">
            <input type="checkbox" :value="format" v-model="form.allowedExtensions" /> {{ format }}
          </label>
        </div>
        <p class="text-sm">JPG 包含 JPEG，TIFF 包含 TIF。每个文件最多 100 MB，反向代理可能另有限制。</p>
        <div class="grid sm:grid-cols-3 gap-4">
          <label v-for="(label, role) in roles" :key="role">{{ label }}上限 (MB)
            <input class="input" type="number" min="1" max="100" required v-model.number="sizes[role]" />
          </label>
        </div>
        <label class="block">网页登录后默认可见性（认证 API 省略时仍默认私有）
          <select v-model="form.defaultUserVisibility" class="input">
            <option value="private">仅本人及管理员</option><option value="public">所有访客</option>
          </select>
        </label>
        <label class="block"><input type="checkbox" v-model="form.processing.enableCompression" /> 开启全站图片压缩</label>
        <div class="flex flex-wrap gap-4" v-if="form.processing.enableCompression">
          <label>质量 <input type="number" class="input" min="1" max="100" required v-model.number="form.processing.quality" /></label>
          <label>输出 <select class="input" v-model="form.processing.convertTo">
            <option value="none">保持格式</option><option value="webp">WebP</option><option value="png">PNG</option>
          </select></label>
          <p class="text-sm">动画、图标、BMP 和 SVG 保留原文件。</p>
        </div>
        <h3 class="font-semibold pt-3">匿名权限与频率</h3>
        <label class="block"><input type="checkbox" v-model="form.allowAnonymousUpload" /> 允许匿名公开上传</label>
        <label v-if="form.allowAnonymousUpload" class="block"><input type="checkbox" v-model="form.allowConcurrent" /> 允许同一 IP 同时匿名上传</label>
        <div class="grid sm:grid-cols-2 gap-3">
          <label v-for="(label, key) in limits" :key="key">{{ label }}（次/IP/分钟）
            <input class="input" type="number" min="1" max="1000" required v-model.number="form.limits[key]" />
          </label>
        </div>
        <h3 class="font-semibold pt-3">内容审核</h3>
        <p class="text-sm text-amber-600">开启后所有新图片（包括私有图片）都会送到所选服务。待审及失败项保持隐藏，可在统计页重审或人工放行。</p>
        <label class="block"><input type="checkbox" v-model="form.contentSafety.enabled" /> 启用图片审核</label>
        <div v-if="form.contentSafety.enabled" class="space-y-3">
          <select v-model="form.contentSafety.provider" class="input" aria-label="审核服务">
            <option v-if="form.contentSafety.provider === 'elysiatools'" value="elysiatools" disabled>旧服务已下线，请重新选择</option>
            <option value="nsfwdet">nsfwdet.com（密钥通过环境变量 NSFWDET_API_KEY 配置）</option>
            <option value="nsfw_detector">自建 nsfw_detector（密钥通过环境变量 NSFW_DETECTOR_API_KEY 配置）</option>
          </select>
          <label v-if="form.contentSafety.provider === 'nsfwdet'" class="block">判定阈值（0–1，默认 0.5）
            <input class="input" type="number" step="0.05" min="0" max="1" v-model.number="form.contentSafety.providers.nsfwdet.threshold" />
          </label>
          <template v-if="form.contentSafety.provider === 'nsfw_detector'">
            <label class="block">自建服务公网地址
              <input class="input" type="url" required v-model="form.contentSafety.providers.nsfw_detector.apiUrl" placeholder="https://example.com/detect" />
            </label>
            <label class="block">判定阈值（0–1，默认 0.8）
              <input class="input" type="number" step="0.05" min="0" max="1" v-model.number="form.contentSafety.providers.nsfw_detector.threshold" />
            </label>
            <p class="text-xs text-gray-500">自建服务需接收 multipart <code>file</code> 字段并返回 <code>{"status":"success","result":{"nsfw":0.1}}</code>。</p>
          </template>
          <label class="block">
            <input type="checkbox" v-model="form.contentSafety.autoBlacklistIp" /> 违规时自动拉黑来源 IP
          </label>
          <p v-if="form.contentSafety.autoBlacklistIp" class="text-xs text-amber-600">
            警告：若位于共享 NAT、代理或管理员本人误传违规图，该来源 IP 的所有上传都会被拦截。
          </p>
        </div>
        <button class="btn-primary block mt-4" type="submit">{{ saving ? '保存中…' : '保存上传策略' }}</button>
      </fieldset>
    </form>
  </section>
</template>

<script setup>
import { useAuthStore } from '~/stores/auth'
import { useToastStore } from '~/stores/toast'
import { MEDIA_FORMATS } from '../../../shared/mediaFormats.js'
const auth = useAuthStore()
const toast = useToastStore()
const form = ref(null)
const sizes = reactive({})
const saving = ref(false)
const error = ref('')
const roles = { anonymous: '访客', user: '普通用户', admin: '管理员' }
const limits = { anonymousPerMin: '访客', authenticatedPerMin: '登录上传', urlImportPerMin: 'URL 导入', loginPerMin: '登录' }
function populate(data) {
  data.contentSafety.providers ||= {}
  data.contentSafety.providers.nsfwdet ||= { apiUrl: 'https://nsfwdet.com/api/v1/detect-nsfw', threshold: 0.5 }
  data.contentSafety.providers.nsfw_detector ||= { apiUrl: '', threshold: 0.8 }
  for (const key in roles) sizes[key] = Math.round(data.sizeLimits[key] / 1048576)
  form.value = data
}
async function load() {
  error.value = ''
  form.value = null
  try {
    const res = await $fetch('/api/upload-policy', { headers: auth.authHeader })
    populate(res.data)
  } catch { error.value = '上传策略加载失败，已阻止保存' }
}
async function save() {
  if (saving.value || !form.value) return
  if (!form.value.allowedExtensions.length) return toast.error('请至少选择一种格式')
  saving.value = true
  try {
    const payload = JSON.parse(JSON.stringify(form.value))
    for (const key in roles) payload.sizeLimits[key] = Math.round(Number(sizes[key]) * 1048576)
    const res = await $fetch('/api/upload-policy', { method: 'PUT', body: payload, headers: auth.authHeader })
    populate(res.data)
    toast.success('上传策略已保存')
  } catch (e) {
    if (e.statusCode === 409) error.value = '上传策略已在别处修改'
    toast.error(e.data?.message || '保存失败')
  } finally { saving.value = false }
}
onMounted(load)
</script>
