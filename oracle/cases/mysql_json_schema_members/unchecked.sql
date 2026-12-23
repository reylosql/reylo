select p.doc->'$.kind' as kind, json_object('k', p.doc->>'$.kind') as o from plain p
