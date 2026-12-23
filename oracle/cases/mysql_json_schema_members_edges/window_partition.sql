select json_object('k', doc->'$.kind') as o, row_number() over (partition by doc->>'$.kind') as r, doc->>'$.kind' as k from t
