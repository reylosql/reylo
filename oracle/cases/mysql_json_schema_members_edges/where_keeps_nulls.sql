select t.doc->>'$.kind' as k, json_object('k', t.doc->'$.kind') as o from other o left join t on t.id = o.id where coalesce(t.id, 1) = 1
