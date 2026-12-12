import { useMemo, useState } from 'react'
import type { Plugin } from './constants'
import { filterListItems } from './searchFilter'

export function useSearch(plugins: Plugin[]) {
  const [query, setQuery] = useState('')

  const filtered = useMemo(() => filterListItems(plugins, query), [query, plugins])

  return { query, setQuery, filtered }
}
