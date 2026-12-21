import { es, LANGUAGES } from './translations'

// The desktop shelf is always presented in Spanish.
export function getResolvedLanguage(): string { return 'es' }

function getNestedProp(obj: any, path: string): string | undefined {
  const parts = path.split('.')
  let curr = obj
  for (const part of parts) {
    if (!curr || typeof curr !== 'object') return undefined
    curr = curr[part]
  }
  return typeof curr === 'string' ? curr : undefined
}

/**
 * Main translation function.
 * E.g., t('header.searchPlaceholder')
 * E.g., t('behaviour.updateAvailableTitle', { version: '0.3.1' })
 */
export function t(path: string, params?: Record<string, string | number>): string {
  let val = getNestedProp(es, path) || path
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      val = val.replace(new RegExp(`\\{${k}\\}`, 'g'), String(v))
    }
  }

  return val
}


const spanish = { t, language: 'es', resolvedLang: 'es', languages: LANGUAGES.filter(l => l.code === 'es') }
export function useTranslation() { return spanish }
