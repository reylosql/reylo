select doc->>'$.kind' as k, json_object('k', doc->'$.kind', 'n', count(*)) as o from t where id < :m
