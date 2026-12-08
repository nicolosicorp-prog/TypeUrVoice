import { useEffect, useMemo, useState } from 'react'
import { ChevronDown, ChevronRight, RotateCcw, X } from 'lucide-react'
import { Section } from '../ui/Section'
import { Input } from '../ui/Input'
import { FieldChips, toggleField, fieldLabel } from '../glossary/FieldChips'
import { api } from '../../lib/tauri'
import { LANGUAGES } from '../../lib/constants'
import type { GlossaryOverview, Settings } from '../../types'

interface Props {
  settings: Settings
  onUpdate: (patch: Partial<Settings>) => void
}

const langName = (code: string) => LANGUAGES.find(l => l.code === code)?.label ?? code

/** Pick field glossaries and look through their terms; × removes a wrong
 *  term (kept in `glossaryRemoved`, so an update never brings it back). */
export function GlossaryPanel({ settings, onUpdate }: Props) {
  // Languages the user records in: primary, plus secondary when it's on.
  const languages = useMemo(() => {
    const out: string[] = []
    for (const l of [settings.primaryLanguage, settings.secondaryShortcut ? settings.secondaryLanguage : '']) {
      const code = (l || '').slice(0, 2).toLowerCase()
      if (code && code !== 'au' && !out.includes(code)) out.push(code)
    }
    return out.length ? out : ['en']
  }, [settings.primaryLanguage, settings.secondaryLanguage, settings.secondaryShortcut])

  const [language, setLanguage] = useState(languages[0])
  const [overview, setOverview] = useState<GlossaryOverview | null>(null)
  const [open, setOpen] = useState<string | null>(null)

  useEffect(() => {
    if (!languages.includes(language)) setLanguage(languages[0])
  }, [languages, language])

  useEffect(() => {
    api.glossaryOverview(language).then(setOverview).catch(() => setOverview(null))
  }, [language])

  const counts = Object.fromEntries((overview?.fields ?? []).map(f => [f.id, f.count]))
  const removed = useMemo(
    () => new Set(settings.glossaryRemoved.map(t => t.toLowerCase())),
    [settings.glossaryRemoved],
  )

  const toggle = (id: string) => {
    const next = toggleField(settings.glossaries, id)
    if (next !== settings.glossaries) onUpdate({ glossaries: next })
  }
  const removeTerm = (term: string) => {
    if (!removed.has(term.toLowerCase())) onUpdate({ glossaryRemoved: [...settings.glossaryRemoved, term] })
  }
  const restoreTerm = (term: string) => {
    onUpdate({ glossaryRemoved: settings.glossaryRemoved.filter(t => t.toLowerCase() !== term.toLowerCase()) })
  }

  return (
    <Section title="Glossaries">
      <div style={{ fontSize: 'var(--text-xs)', color: 'var(--text-secondary)', marginTop: -4 }}>
        Field terms that help jargon and names come out spelled right. Pick up to 3.
      </div>

      {languages.length > 1 && (
        <div role="radiogroup" aria-label="Glossary language" style={{ display: 'flex', gap: 4 }}>
          {languages.map(l => (
            <button
              key={l}
              type="button"
              role="radio"
              aria-checked={l === language}
              onClick={() => setLanguage(l)}
              style={{
                padding: '2px 10px', borderRadius: 999, fontSize: 'var(--text-xs)', fontFamily: 'inherit',
                border: `1px solid ${l === language ? 'var(--border-focus)' : 'var(--border-default)'}`,
                background: l === language ? 'var(--bg-active)' : 'transparent',
                color: 'var(--text-primary)', cursor: 'pointer',
              }}
            >
              {langName(l)}
            </button>
          ))}
        </div>
      )}

      <FieldChips selected={settings.glossaries} onToggle={toggle} counts={counts} />

      {overview && !overview.available && (
        <div style={{ fontSize: 'var(--text-xs)', color: 'var(--text-tertiary)' }}>
          No glossaries in {langName(language)} yet. Add your own words below.
        </div>
      )}

      {overview?.available && settings.glossaries.map(field => (
        <GlossaryTerms
          key={`${field}-${language}`}
          field={field}
          language={language}
          removed={removed}
          open={open === field}
          onOpen={() => setOpen(o => (o === field ? null : field))}
          onRemove={removeTerm}
          onRestore={restoreTerm}
        />
      ))}

      <div style={{ fontSize: 'var(--text-xs)', color: 'var(--text-tertiary)' }}>
        × removes a wrong term. A misheard word in a transcript? Fix it in History and TypeUrVoice learns it.
      </div>
    </Section>
  )
}

interface TermsProps {
  field: string
  language: string
  removed: Set<string>
  open: boolean
  onOpen: () => void
  onRemove: (term: string) => void
  onRestore: (term: string) => void
}

function GlossaryTerms({ field, language, removed, open, onOpen, onRemove, onRestore }: TermsProps) {
  const [terms, setTerms] = useState<string[]>([])
  const [query, setQuery] = useState('')

  useEffect(() => {
    api.glossaryTerms(field, language).then(setTerms).catch(() => setTerms([]))
  }, [field, language])

  const active = terms.filter(t => !removed.has(t.toLowerCase()))
  const gone = terms.filter(t => removed.has(t.toLowerCase()))
  const q = query.trim().toLowerCase()
  const shown = q ? active.filter(t => t.toLowerCase().includes(q)) : active

  return (
    <div style={{ border: '1px solid var(--border-default)', borderRadius: 'var(--radius)' }}>
      <button
        type="button"
        onClick={onOpen}
        aria-expanded={open}
        style={{
          width: '100%', display: 'flex', alignItems: 'center', gap: 6, padding: '8px 10px',
          background: 'none', border: 'none', color: 'var(--text-primary)', cursor: 'pointer',
          fontSize: 'var(--text-sm)', fontFamily: 'inherit', textAlign: 'left',
        }}
      >
        {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        <span style={{ fontWeight: 500 }}>{fieldLabel(field)}</span>
        <span style={{ color: 'var(--text-tertiary)', fontSize: 'var(--text-xs)' }}>
          {active.length} terms{gone.length ? ` · ${gone.length} removed` : ''}
        </span>
      </button>

      {open && (
        <div style={{ padding: '0 10px 10px', display: 'flex', flexDirection: 'column', gap: 8 }}>
          <Input placeholder="Find a term" value={query} onChange={e => setQuery(e.target.value)} aria-label={`Find a ${fieldLabel(field)} term`} />
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 4 }}>
            {shown.map(t => (
              <span key={t} style={pill}>
                {t}
                <button type="button" onClick={() => onRemove(t)} aria-label={`Remove ${t}`} title="Remove" style={pillButton}>
                  <X size={10} />
                </button>
              </span>
            ))}
            {shown.length === 0 && (
              <span style={{ fontSize: 'var(--text-xs)', color: 'var(--text-tertiary)' }}>No matching terms.</span>
            )}
          </div>
          {gone.length > 0 && (
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 4, alignItems: 'center' }}>
              <span style={{ fontSize: 'var(--text-xs)', color: 'var(--text-tertiary)', marginRight: 2 }}>Removed:</span>
              {gone.map(t => (
                <span key={t} style={{ ...pill, color: 'var(--text-tertiary)', textDecoration: 'line-through' }}>
                  {t}
                  <button type="button" onClick={() => onRestore(t)} aria-label={`Restore ${t}`} title="Restore" style={pillButton}>
                    <RotateCcw size={10} />
                  </button>
                </span>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  )
}

const pill: React.CSSProperties = {
  display: 'inline-flex', alignItems: 'center', gap: 4,
  padding: '2px 8px', borderRadius: 999,
  background: 'var(--bg-tertiary)', border: '1px solid var(--border-default)',
  fontSize: 'var(--text-xs)', color: 'var(--text-primary)',
}

const pillButton: React.CSSProperties = {
  background: 'none', border: 'none', color: 'var(--text-tertiary)',
  cursor: 'pointer', padding: 0, display: 'flex',
}
