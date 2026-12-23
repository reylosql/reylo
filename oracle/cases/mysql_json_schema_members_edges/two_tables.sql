select a.doc->>'$.kind' as ka, b.doc->>'$.kind' as kb, json_object('a', a.doc->'$.kind', 'b', b.doc->'$.kind') as o from t a left join t2 b on b.id = a.id
