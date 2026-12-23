select doc ->> 'kind' as kind, doc -> 'light' -> 0 as light from docs where doc ->> 'kind' is not null and doc -> 'light' is not null
