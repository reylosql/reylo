select json_object('k', t.doc->'$.kind', 'n', (select count(t.id))) as o, t.doc->>'$.kind' as k from t where t.id < :m
