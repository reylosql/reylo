select t.doc->>'$.kind' as k, json_object('k', t.doc->'$.kind') as o from other o left join t on t.id = o.id where (t.id = o.id) is not false
