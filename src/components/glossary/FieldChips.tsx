import { Stethoscope, Scale, Calculator, Megaphone, Code, Briefcase, Check } from 'lucide-react'
import type { GlossaryFieldId } from '../../types'

/** Glossary fields in display order — ids match `processing::glossary::FIELDS`. */
export const GLOSSARY_FIELDS: { id: GlossaryFieldId; label: string; Icon: typeof Code }[] = [
  { id: 'medicine', label: 'Medicine', Icon: Stethoscope },
  { id: 'law', label: 'Law', Icon: Scale },
  { id: 'accounting', label: 'Finance', Icon: Calculator },
  { id: 'marketing', label: 'Marketing', Icon: Megaphone },
  { id: 'software', label: 'Software', Icon: Code },
  { id: 'office', label: 'Office', Icon: Briefcase },
]

/** Most glossaries a user can pick — matches `glossary::MAX_SELECTED`. */
export const MAX_GLOSSARIES = 3

export function fieldLabel(id: string): string {
  return GLOSSARY_FIELDS.find(f => f.id === id)?.label ?? id
}

interface Props {
  selected: string[]
  onToggle: (id: GlossaryFieldId) => void
  /** Term counts per field for the current language (omit to hide counts). */
  counts?: Partial<Record<string, number>>
}

/** Tap-to-pick field chips, up to MAX_GLOSSARIES. Shared by onboarding and
 *  Settings → Dictionary. */
export function FieldChips({ selected, onToggle, counts }: Props) {
  const full = selected.length >= MAX_GLOSSARIES
  return (
    <div role="group" aria-label="Fields" style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
      {GLOSSARY_FIELDS.map(({ id, label, Icon }) => {
        const on = selected.includes(id)
        const blocked = !on && full
        const count = counts?.[id]
        return (
          <button
            key={id}
            type="button"
            aria-pressed={on}
            onClick={() => onToggle(id)}
            title={blocked ? `Pick up to ${MAX_GLOSSARIES}. Remove one first.` : undefined}
            style={{
              display: 'inline-flex', alignItems: 'center', gap: 6,
              padding: '6px 10px', borderRadius: 'var(--radius)',
              border: `1px solid ${on ? 'var(--border-focus)' : 'var(--border-default)'}`,
              background: on ? 'var(--bg-active)' : 'var(--bg-secondary)',
              color: blocked ? 'var(--text-tertiary)' : 'var(--text-primary)',
              fontSize: 'var(--text-sm)', fontFamily: 'inherit',
              cursor: blocked ? 'not-allowed' : 'pointer',
              transition: 'all var(--t-fast, 120ms)',
            }}
          >
            {on ? <Check size={13} /> : <Icon size={13} />}
            {label}
            {count != null && count > 0 && (
              <span style={{ fontSize: 'var(--text-xs)', color: 'var(--text-tertiary)' }}>{count}</span>
            )}
          </button>
        )
      })}
    </div>
  )
}

/** Toggle `id` in `selected`, refusing to go past MAX_GLOSSARIES. */
export function toggleField(selected: string[], id: string): string[] {
  if (selected.includes(id)) return selected.filter(x => x !== id)
  if (selected.length >= MAX_GLOSSARIES) return selected
  return [...selected, id]
}

/** Split "Acme, TypeUrVoice; Jana Nováková" into dictionary words. */
export function parseWords(text: string): string[] {
  return text.split(/[,;\n]/).map(w => w.trim()).filter(Boolean)
}
