select a.doc->>'$.kind' as k, b.doc->>'$.kind' as kb, json_object('a', a.doc->'$.sub', 'b', b.doc->'$.sub') as o from t a left join t b on b.id = a.id + 1
