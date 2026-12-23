select t.doc->>'$.kind' as k, json_object('k', t.doc->'$.kind') as o from other o left join (t join nodoc n on n.id = t.id) on t.id = o.id
