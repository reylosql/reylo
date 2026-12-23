select json_object('k', t.doc->'$.kind', 'l', l.z) as o, t.doc->>'$.kind' as k from t, lateral (select t.id as z) l
