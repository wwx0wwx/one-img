import { readFileSync } from 'fs'
import { execSync } from 'child_process'
import { resolve } from 'path'

const packageJson = JSON.parse(readFileSync(resolve(process.cwd(), 'package.json'), 'utf-8'))
const appVersion = packageJson.version || '0.1.2'
let buildRev = 'build'
try {
  buildRev = execSync('git rev-parse --short HEAD', { stdio: ['ignore', 'pipe', 'ignore'] }).toString().trim() || 'build'
} catch {
  buildRev = Date.now().toString(36)
}
const buildAssetsDir = process.env.NUXT_APP_BUILD_ASSETS_DIR || `/_nuxt/v${appVersion}-${buildRev}/`

export default defineNuxtConfig({
  ssr: false,

  future: {
    compatibilityVersion: 4
  },

  compatibilityDate: '2025-12-12',

  spaLoadingTemplate: true,

  modules: [
    '@pinia/nuxt',
    '@nuxt/icon'
  ],

  icon: {
    clientBundle: {
      scan: true,
      icons: [
        'heroicons:arrow-down-tray', 'heroicons:arrow-left-on-rectangle', 'heroicons:arrow-path',
        'heroicons:arrow-right-on-rectangle', 'heroicons:arrow-top-right-on-square', 'heroicons:arrow-up',
        'heroicons:arrow-uturn-left', 'heroicons:bars-3', 'heroicons:bell', 'heroicons:chart-bar',
        'heroicons:chat-bubble-left-right', 'heroicons:check-circle', 'heroicons:check-solid',
        'heroicons:chevron-left', 'heroicons:chevron-right', 'heroicons:clipboard-document',
        'heroicons:clock', 'heroicons:cloud-arrow-up', 'heroicons:code-bracket', 'heroicons:cog-6-tooth',
        'heroicons:envelope', 'heroicons:exclamation-circle', 'heroicons:exclamation-triangle',
        'heroicons:eye', 'heroicons:eye-slash', 'heroicons:globe-alt', 'heroicons:home',
        'heroicons:information-circle', 'heroicons:link', 'heroicons:lock-closed',
        'heroicons:magnifying-glass', 'heroicons:megaphone', 'heroicons:moon-solid',
        'heroicons:no-symbol', 'heroicons:paper-airplane', 'heroicons:photo', 'heroicons:play',
        'heroicons:rocket-launch', 'heroicons:shield-exclamation', 'heroicons:sparkles',
        'heroicons:sun-solid', 'heroicons:trash', 'heroicons:user', 'heroicons:users',
        'heroicons:key', 'heroicons:x-circle', 'heroicons:x-mark'
      ]
    }
  },

  css: [
    '~/assets/css/main.css'
  ],

  postcss: {
    plugins: {
      tailwindcss: {},
      autoprefixer: {}
    }
  },

  app: {
    // 每次构建使用独立版本化资源目录，防止 CDN/浏览器缓存混用旧 JS 与新 CSS
    buildAssetsDir,
    head: {
      htmlAttrs: { lang: 'zh-CN' },
      title: 'OneImg',
      script: [
        {
          innerHTML: `try{var t=localStorage.getItem('oneimg-theme');if(t==='dark'||(!t&&matchMedia('(prefers-color-scheme: dark)').matches)){document.documentElement.classList.add('dark');document.documentElement.style.colorScheme='dark'}}catch(e){}`,
          tagPosition: 'head'
        }
      ],
      meta: [
        { charset: 'utf-8' },
        { name: 'viewport', content: 'width=device-width, initial-scale=1' },
        { name: 'description', content: 'OneImg：简单易用的个人媒体床' }
      ],
      link: [
        { rel: 'icon', type: 'image/png', href: '/favicon.png' }
      ]
    }
  },

  runtimeConfig: {
    appVersion,
    public: {
      apiBase: ''
    }
  }
})
