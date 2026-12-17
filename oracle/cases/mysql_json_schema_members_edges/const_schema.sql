select doc->>'$.kind' as k, doc->'$.kind' as j, json_object('k', doc->'$.kind', 'u', doc->>'$.kind') as o from c
