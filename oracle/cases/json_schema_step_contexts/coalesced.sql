select coalesce(doc -> 'deep' -> 1 -> 0 ->> 'k', 'none') as k, coalesce(doc['opt'][0], doc -> 'pair' -> 1) as o, nullif(doc -> 'pair' ->> 0, 'p') as p from docs
