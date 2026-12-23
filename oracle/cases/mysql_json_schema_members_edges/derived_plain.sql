select x.k, x.o from (select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o from t) x
