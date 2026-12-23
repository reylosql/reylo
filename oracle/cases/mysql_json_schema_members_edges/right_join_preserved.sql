select t.doc->>'$.kind' as k, t.doc->'$.sub.plan' as p, json_object('k', t.doc->'$.kind') as o from other o right join t on t.id = o.id
