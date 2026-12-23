select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o from t2 right join t using (doc)
