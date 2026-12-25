select id, doc, doc->'$.name' as name, doc->>'$.kind' as kind, upper(doc->>'$.name') as loud, (doc) as wrapped, alt from docs
