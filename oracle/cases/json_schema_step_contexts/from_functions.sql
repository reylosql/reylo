select x -> 0 as x0, e -> 'k' as ek from docs, jsonb_extract_path(doc, 'deep', '-1') as x, jsonb_array_elements(doc -> 'deep' -> 0) as e
