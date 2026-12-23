select t.doc->'$.kind' as kind, json_object('k', t.doc->>'$.kind') as o from plain p left join tickets t on t.id = p.id
