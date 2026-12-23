select doc->>'$.kind' as kind, doc->'$.kind' as k, count(*) as n from tickets group by doc->>'$.kind', doc->'$.kind' with rollup
