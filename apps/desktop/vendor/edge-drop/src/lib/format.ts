/**
 * Small display helpers for clipboard item previews.
 */
import { t } from '../i18n'

/** Truncate long text for list previews. */
export function previewText(text: string, max = 160): string {
  if (!text) return ''
  const head = text.length > max * 4 ? text.slice(0, max * 4) : text
  const single = head.replace(/\s+/g, ' ').trim()
  if (single.length <= max) return single
  return single.slice(0, max - 1) + '…'
}

/** Human-readable byte size. */
export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

/** Pull a filename out of a path, cross-platform. */
export function basename(p: string): string {
  const norm = p.replace(/\\/g, '/')
  const parts = norm.split('/').filter(Boolean)
  return parts[parts.length - 1] ?? p
}

/** Formats a path into a clean display title (internal hashes become Screenshot or Image + time). */
export function formatImageDisplayName(
  path: string,
  capturedAt?: number,
  source?: 'screenshot' | 'image',
  originalName?: string
): string {
  if (originalName && originalName.trim()) return originalName
  const name = basename(path)
  const isInternalHash = /^[a-z0-9]{6,12}-[a-z0-9]{6,12}\.[a-z0-9]+$/i.test(name) || path.includes('edge-drop/images') || path.includes('edge-drop\\images') || path.includes('edge-drop/temp') || path.includes('edge-drop\\temp')

  if (isInternalHash) {
    const label = source === 'image' ? t('item.imageItem') : t('item.screenshot')
    if (capturedAt) {
      const d = new Date(capturedAt)
      const dateStr = d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
      const timeStr = d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })
      return `${label} ${dateStr}, ${timeStr}`
    }
    return label
  }
  return name
}

/** Is this a path to an image (by extension)? */
const IMG_EXT = /\.(png|jpe?g|gif|webp|bmp|svg|avif|ico|tiff?|jfif|pjpeg|pjp)$/i
export function isImagePath(p: string): boolean {
  return IMG_EXT.test(p)
}
