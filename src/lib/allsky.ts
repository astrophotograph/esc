import type { AllskySettings } from '../stores/uiStore'

/**
 * Compute the effective allsky image URL from the configured camera settings.
 * Returns '' when nothing usable is configured.
 *
 * Single source of truth shared by the Settings panel (preview) and the
 * AllskyPanel (display) so the two can't drift.
 */
export function allskyImageUrl(s: AllskySettings): string {
  const host = s.hostname.trim()
  switch (s.cameraType) {
    case 'teamallsky':
      return host ? `http://${host}/current/tmp/image.jpg` : ''
    case 'indi':
      return host ? `http://${host}/indi-allsky/latestimage` : ''
    case 'custom':
      return s.customUrl.trim()
    default:
      return ''
  }
}

/**
 * Append a cache-busting token so each refresh re-fetches the latest frame
 * instead of showing the browser-cached image.
 */
export function withCacheBust(url: string, token: number | string): string {
  if (!url) return url
  const hash = url.indexOf('#')
  const base = hash === -1 ? url : url.slice(0, hash)
  const tail = hash === -1 ? '' : url.slice(hash)
  const sep = base.includes('?') ? '&' : '?'
  return `${base}${sep}_t=${token}${tail}`
}
