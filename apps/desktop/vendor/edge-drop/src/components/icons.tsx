/**
 * UI icons. Lucide strokes at 16px with width 2.2 rasterize into boxes on
 * the software compositor — keep a hairline weight and let size scale the
 * path, not the stroke.
 */
import type { LucideIcon } from 'lucide-react'
import type { SVGProps } from 'react'
import {
  ChevronLeft,
  ChevronUp,
  ChevronDown,
  ExternalLink,
  Search,
  Pin,
  Trash2,
  Copy,
  Settings as SettingsGear,
  Image as ImageGraphic,
  Link,
  X,
  Minus,
  Maximize2,
  Minimize2,
  FolderOpen,
  Check,
  RotateCcw,
  Type,
  Files,
  Globe,
} from 'lucide-react'

type P = SVGProps<SVGSVGElement>

function uiIcon(Icon: LucideIcon, fallback = 16) {
  return (p: P) => {
    const size = Number(p.width ?? p.height ?? fallback)
    return (
      <Icon
        size={size}
        strokeWidth={size <= 14 ? 1.55 : 1.7}
        absoluteStrokeWidth
        {...(p as any)}
      />
    )
  }
}

export const RotateCcwIcon = uiIcon(RotateCcw)
export const GlobeIcon = uiIcon(Globe)
export const ChevronLeftIcon = uiIcon(ChevronLeft)
export const ChevronUpIcon = uiIcon(ChevronUp)
export const ChevronDownIcon = uiIcon(ChevronDown)
export const ExternalLinkIcon = uiIcon(ExternalLink)
export const SearchIcon = uiIcon(Search)
export const PinIcon = uiIcon(Pin)
export const PinFillIcon = (p: P) => {
  const size = Number(p.width ?? p.height ?? 16)
  return <Pin size={size} strokeWidth={size <= 14 ? 1.55 : 1.7} absoluteStrokeWidth fill="currentColor" {...(p as any)} />
}
export const TrashIcon = uiIcon(Trash2)
export const CopyIcon = uiIcon(Copy)
export const GearIcon = uiIcon(SettingsGear)
export const ImageIcon = uiIcon(ImageGraphic)
export const LinkIcon = uiIcon(Link)
export const CloseIcon = uiIcon(X)
export const MinusIcon = uiIcon(Minus)
export const ExpandIcon = uiIcon(Maximize2)
export const ContractIcon = uiIcon(Minimize2)
export const FolderOpenIcon = uiIcon(FolderOpen)
export const CheckIcon = uiIcon(Check)
export const ClockIcon = (p: P) => {
  const size = Number(p.width ?? p.height ?? 16)
  return (
    <svg
      viewBox="15.3 18 64 64"
      width={size}
      height={size}
      fill="currentColor"
      {...(p as any)}
    >
      <path d="M28.1,48C28,48.7,28,49.3,28,50h-6c0-0.7,0-1.3,0.1-2H28.1z" />
      <path d="M51.5,36h-3c-0.8,0-1.5,0.7-1.5,1.5v13.1c0,0.4,0.2,0.8,0.4,1.1l8.4,8.4c0.6,0.6,1.5,0.6,2.1,0l2.1-2.1c0.6-0.6,0.6-1.5,0-2.1L53,48.8V37.5C53,36.7,52.3,36,51.5,36z" />
      <path d="M50,22c-14.8,0-26.9,11.5-27.9,26c0,0.3-0.1,0.7-0.1,1h-4.5c-1.3,0-2,1.5-1.2,2.4l7.5,9.1c0.6,0.7,1.7,0.7,2.3,0l7.5-9.1c0.8-1,0.1-2.4-1.2-2.4H28c0-0.3,0-0.7,0-1c1-11.2,10.5-20,21.9-20c13,0,23.3,11.3,21.9,24.5C70.8,62,61.8,71,52.2,71.9c-7.1,0.7-13.8-1.9-18.5-7c-0.6-0.7-1.4-1.1-2.2-0.1l-2.4,2.9c-0.5,0.6-0.1,1,0.4,1.5c5.4,5.7,12.8,8.9,20.8,8.8c14.4-0.2,26.5-11.6,27.5-26C79.1,35.7,66.1,22,50,22z" />
    </svg>
  )
}
export const TypeIcon = uiIcon(Type)
export const FilesIcon = uiIcon(Files)

import { CustomFileIcon, FileStackPhoto } from './CustomFileIcon'
export { CustomFileIcon, CustomFileIcon as FileKindIcon, FileStackPhoto }

