/** Emoji library categories. Only the category ids are still read by the store. */

const CATEGORY_ORDER = [
  { id: 'recents', sources: [] as const, labelKey: 'emoji.recents' },
  { id: 'smileys', sources: ['Smileys & Emotion', 'People & Body'] as const, labelKey: 'emoji.smileys' },
  { id: 'animals', sources: ['Animals & Nature'] as const, labelKey: 'emoji.animals' },
  { id: 'food', sources: ['Food & Drink'] as const, labelKey: 'emoji.food' },
  { id: 'travel', sources: ['Travel & Places'] as const, labelKey: 'emoji.travel' },
  { id: 'activities', sources: ['Activities'] as const, labelKey: 'emoji.activities' },
  { id: 'objects', sources: ['Objects'] as const, labelKey: 'emoji.objects' },
  { id: 'symbols', sources: ['Symbols', 'Flags'] as const, labelKey: 'emoji.symbols' }
] as const

export type EmojiCategoryId = (typeof CATEGORY_ORDER)[number]['id']
