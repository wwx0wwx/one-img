export const IMAGE_FORMATS = ['jpeg', 'jpg', 'png', 'gif', 'webp', 'avif', 'svg', 'bmp', 'ico', 'apng', 'tiff', 'tif']
export const VIDEO_FORMATS = ['mp4', 'webm', 'mov']
export const ALL_MEDIA_FORMATS = [...IMAGE_FORMATS, ...VIDEO_FORMATS]

export const MIME_BY_EXT = {
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  png: 'image/png',
  gif: 'image/gif',
  webp: 'image/webp',
  avif: 'image/avif',
  svg: 'image/svg+xml',
  bmp: 'image/bmp',
  ico: 'image/x-icon',
  apng: 'image/apng',
  tiff: 'image/tiff',
  tif: 'image/tiff',
  mp4: 'video/mp4',
  webm: 'video/webm',
  mov: 'video/quicktime'
}

export function normalizeExtension(ext = '') {
  const normalized = String(ext).toLowerCase().trim().replace(/^\./, '')
  if (normalized === 'jpeg') return 'jpg'
  if (normalized === 'tif') return 'tiff'
  return normalized
}

export const MEDIA_FORMATS = Object.freeze([...new Set(ALL_MEDIA_FORMATS.map(normalizeExtension))])

export function extensionFromMime(type = '') {
  const mime = String(type || '').toLowerCase().split(';')[0].trim()
  if (mime === 'image/jpg') return 'jpg'
  if (mime === 'image/vnd.microsoft.icon') return 'ico'
  return normalizeExtension(Object.keys(MIME_BY_EXT).find(key => MIME_BY_EXT[key] === mime) || '')
}

export function nameFromUrl(url, type = '') {
  const rawName = url.pathname.split('/').pop() || 'remote'
  const mimeExt = extensionFromMime(type)
  const extMatch = rawName.match(/\.([a-zA-Z0-9]+)$/)
  const urlExt = extMatch ? normalizeExtension(extMatch[1]) : ''

  // 若 MIME 能识别为受支持媒体格式，且 URL 后缀缺失/不受支持/与 MIME 冲突，以 MIME 为准
  if (mimeExt) {
    if (!urlExt || !MEDIA_FORMATS.includes(urlExt) || (urlExt !== mimeExt && !(urlExt === 'apng' && mimeExt === 'png'))) {
      const stem = extMatch ? rawName.slice(0, -extMatch[0].length) : rawName
      return `${stem || 'remote'}.${mimeExt}`
    }
    return rawName
  }

  return urlExt ? rawName : (rawName || 'remote')
}
