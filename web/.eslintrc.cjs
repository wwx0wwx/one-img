module.exports = {
  root: true,
  env: { browser: true, node: true, es2022: true },

  globals: {
    // Vue Composition API（Nuxt auto-import）
    ref: 'readonly',
    computed: 'readonly',
    reactive: 'readonly',
    watch: 'readonly',
    watchEffect: 'readonly',
    onMounted: 'readonly',
    onUnmounted: 'readonly',
    nextTick: 'readonly',
    defineProps: 'readonly',
    defineEmits: 'readonly',
    defineExpose: 'readonly',
    definePageMeta: 'readonly',
    // Nuxt routing/util
    navigateTo: 'readonly',
    useRoute: 'readonly',
    useRouter: 'readonly',
    useHead: 'readonly',
    useNuxtApp: 'readonly',
    useFetch: 'readonly',
    useAsyncData: 'readonly',
    useClipboard: 'readonly',
    defineNuxtRouteMiddleware: 'readonly',
    defineNuxtPlugin: 'readonly',
    useRuntimeConfig: 'readonly',
    '$fetch': 'readonly',
    // Custom composables（Nuxt auto-imports from app/composables/）
    useMediaSrc: 'readonly',
    buildDownloadFilename: 'readonly',
    downloadOriginalMedia: 'readonly',
    mediaRequiresAuth: 'readonly'
  },

  parserOptions: {
    ecmaVersion: 'latest',
    sourceType: 'module',
    parser: '@babel/eslint-parser',
    requireConfigFile: false
  },

  rules: {
    'no-undef': 'error',
    'no-unused-vars': ['warn', { argsIgnorePattern: '^_', varsIgnorePattern: '^_' }]
  },

  overrides: [
    {
      files: ['*.vue'],
      parser: 'vue-eslint-parser',
      parserOptions: {
        parser: '@babel/eslint-parser',
        requireConfigFile: false
      }
    },
    {
      files: ['*.mjs'],
      parserOptions: { sourceType: 'module' }
    }
  ],

  ignorePatterns: [
    'node_modules/', '.nuxt/', '.output/', 'dist/', 'pnpm-lock.yaml'
  ]
}
