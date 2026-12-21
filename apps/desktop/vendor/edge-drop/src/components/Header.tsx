import { useStore } from '../store/appStore'
import { GearIcon, CloseIcon, ClockIcon, TypeIcon, LinkIcon, ImageIcon, FilesIcon } from './icons'
import { playButtonClickSound } from '../lib/soundEffects'
import { ShelfSearch } from './ShelfSearch'
import { Film } from 'lucide-react'

import { useTranslation } from '../i18n'
import { ClearMenu } from './ClearMenu'
import type { ClipboardItemDto, TypeFilter } from '../../shared/types'

export interface HeaderProps {
  isHorizontal?: boolean
  itemCount?: number
  clearProps?: {
    items: ClipboardItemDto[]
    disabled: boolean
    panelOpen: boolean
    onClear: (ids: string[]) => void
    onClearAll: () => void
  }
}

export function Header({ isHorizontal = false, clearProps }: HeaderProps = {}) {
  const isStoreBuild = useStore((s) => s.isStoreBuild)
  const { t } = useTranslation()
  const setSettingsOpen = useStore((s) => s.setSettingsOpen)
  const settingsOpen = useStore((s) => s.settingsOpen)
  const updateInfo = useStore((s) => s.updateInfo)
  const settings = useStore((s) => s.settings)

  const typeFilter = useStore((s) => s.typeFilter)
  const setTypeFilter = useStore((s) => s.setTypeFilter)
  const emojiOpen = useStore((s) => s.emojiOpen)
  const setEmojiOpen = useStore((s) => s.setEmojiOpen)

  const FILTERS: {
    id: import('../../shared/types').TypeFilter | 'emoji'
    label: string
    Icon: typeof ClockIcon | typeof Film
  }[] = [
    { id: 'all', label: t('filters.all'), Icon: ClockIcon },
    { id: 'text', label: t('filters.text'), Icon: TypeIcon },
    { id: 'links', label: t('filters.links'), Icon: LinkIcon },
    { id: 'images', label: t('filters.images'), Icon: ImageIcon },
    { id: 'videos', label: 'Videos', Icon: Film },
    { id: 'files', label: t('filters.files'), Icon: FilesIcon }
  ]

  const activeId: (typeof FILTERS)[number]['id'] = emojiOpen ? 'emoji' : typeFilter
  const filterIconSize = isHorizontal ? 14 : 13
  const reduceMotion = !!settings.reduceMotion
  const headerFade = `opacity ${reduceMotion ? '0.01s' : '0.16s'} ease`

  return (
    <div
      className={`header${isHorizontal ? ' header-horizontal' : ''}`}
      style={{
        display: 'flex',
        justifyContent: 'space-between',
        width: '100%',
        alignItems: 'center',
        height: 40,
        padding: isHorizontal ? '0 16px' : '0 14px',
        boxSizing: 'border-box',
        position: 'relative',
        zIndex: isHorizontal ? 250 : 100
      }}
    >
      <div
        style={{
          display: 'grid',
          gridTemplate: '1fr / 1fr',
          alignItems: 'center',
          minWidth: 0,
          flex: 1,
          height: 32,
          overflow: 'visible'
        }}
      >
        <div
          className="filter-segmented-track"
          aria-hidden={settingsOpen}
          style={{
            gridArea: '1 / 1 / 2 / 2',
            position: 'relative',
            display: 'flex',
            alignItems: 'center',
            background: 'transparent',
            border: 'none',
            borderRadius: 999,
            padding: 0,
            marginLeft: 0,
            maxWidth: '100%',
            overflow: 'visible',
            opacity: settingsOpen ? 0 : 1,
            pointerEvents: settingsOpen ? 'none' : 'auto',
            transition: headerFade
          }}
        >
          <div className="wr-filters" role="group" aria-label="Filtros">
            {FILTERS.map(({id,label,Icon}) => {
              const select = () => {
                if (activeId === id) return
                playButtonClickSound()
                if (id === 'emoji') setEmojiOpen(true)
                else setTypeFilter(id as TypeFilter)
              }
              return <button key={id} aria-label={label} title={label} aria-pressed={id === activeId}
                disabled={settingsOpen} onClick={select}
                onPointerEnter={event => { if (event.buttons === 1) select() }}>
                <Icon width={filterIconSize} height={filterIconSize}/>
              </button>
            })}
          </div>
        </div>
        {isHorizontal ? (
          <div
            aria-hidden={!settingsOpen}
            style={{
              gridArea: '1 / 1 / 2 / 2',
              display: 'flex',
              alignItems: 'center',
              gap: 8,
              opacity: settingsOpen ? 1 : 0,
              pointerEvents: settingsOpen ? 'auto' : 'none',
              transition: headerFade
            }}
          >
            <span
              style={{
                fontSize: 12,
                fontWeight: 700,
                color: 'var(--text-primary, #ffffff)',
                letterSpacing: '0.04em',
                textTransform: 'uppercase',
                marginRight: 2
              }}
            >
              {t('header.settings')}
            </span>

          </div>
        ) : (
          <span
            aria-hidden={!settingsOpen}
            style={{
              gridArea: '1 / 1 / 2 / 2',
              fontSize: 13,
              fontWeight: 600,
              color: 'var(--text-secondary, #8e8e93)',
              letterSpacing: '0.01em',
              paddingLeft: 0,
              whiteSpace: 'nowrap',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              maxWidth: 170,
              lineHeight: '28px',
              opacity: settingsOpen ? 1 : 0,
              pointerEvents: 'none',
              transition: headerFade
            }}
          >
            {t('header.settings')}
          </span>
        )}
      </div>

      {isHorizontal && !settingsOpen && !emojiOpen && (
        <div className="header-search header-search-center">
          <ShelfSearch />
        </div>
      )}
      {isHorizontal && !settingsOpen && emojiOpen && (
        <div className="header-search header-search-center" />
      )}
      <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexShrink: 0, paddingRight: 2, position: 'relative', zIndex: 260 }}>
        {isHorizontal && clearProps && !settingsOpen && (
          <ClearMenu {...clearProps} menuDirection="down" />
        )}
        <button
          type="button"
          className={`icon-btn${settingsOpen ? ' active' : ''}`}
          title={settingsOpen ? t('header.close') : t('header.settings')}
          onClick={() => {
            playButtonClickSound()
            if (settingsOpen) {
              setSettingsOpen(false)
              return
            }
            const state = useStore.getState()
            const hasActiveFlyout = !!(state.previewItemId || state.styleFlyoutOpen)
            if (hasActiveFlyout) {
              state.setPreviewItemId(null)
              state.setStyleFlyoutOpen(false)
              setTimeout(() => {
                useStore.getState().setSettingsOpen(true)
              }, 220)
            } else {
              setSettingsOpen(true)
            }
          }}
          style={{
            color: 'var(--text-primary, #ffffff)',
            background: 'transparent',
            border: 'none',
            boxShadow: 'none',
            flexShrink: 0,
            cursor: 'pointer',
            width: 32,
            height: 32,
            display: 'grid',
            placeItems: 'center',
            position: 'relative'
          }}
        >
          <span
            aria-hidden={settingsOpen}
            style={{
              position: 'absolute',
              inset: 0,
              display: 'grid',
              placeItems: 'center',
              opacity: settingsOpen ? 0 : 1,
              transition: headerFade,
              pointerEvents: 'none'
            }}
          >
            <GearIcon />
          </span>
          <span
            aria-hidden={!settingsOpen}
            style={{
              position: 'absolute',
              inset: 0,
              display: 'grid',
              placeItems: 'center',
              opacity: settingsOpen ? 1 : 0,
              transition: headerFade,
              pointerEvents: 'none'
            }}
          >
            <CloseIcon />
          </span>
          {!settingsOpen && !isStoreBuild && (updateInfo?.downloaded || updateInfo?.hasUpdate) && (
            <span
              style={{
                position: 'absolute',
                top: 6,
                right: 6,
                width: 6,
                height: 6,
                borderRadius: '50%',
                backgroundColor: '#30d158',
                border: '1.5px solid #000000',
                boxShadow: '0 0 8px rgba(48, 209, 88, 0.7)',
                pointerEvents: 'none'
              }}
            />
          )}
        </button>
      </div>
    </div>
  )
}
