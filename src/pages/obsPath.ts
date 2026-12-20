/**
 * The address of the OBS page: `/obs/<telescope id>`, or `/obs` for "the
 * telescope that is connected".
 */

/** The telescope an OBS address names (null: none named), or null when the path is not the OBS page. */
export function matchObsPath(pathname: string): { telescopeId: string | null } | null {
  const match = /^\/obs(?:\/([^/]*))?\/?$/.exec(pathname)
  if (!match) return null
  const raw = match[1] ?? ''
  if (raw === '') return { telescopeId: null }
  try {
    return { telescopeId: decodeURIComponent(raw) }
  } catch {
    return { telescopeId: raw }
  }
}

/**
 * The address to give OBS for a telescope. The page is served by the web
 * server; the desktop app's own window is not reachable from OBS, so there
 * the link points at the web server's usual port on this machine.
 */
export function obsLink(telescopeId: string, isTauri: boolean, origin: string): string {
  const base = isTauri ? 'http://localhost:9846' : origin
  return `${base}/obs/${encodeURIComponent(telescopeId)}`
}
