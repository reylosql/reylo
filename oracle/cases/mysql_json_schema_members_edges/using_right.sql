select t.doc->>'$.kind' as k, json_object('k', t.doc->'$.kind') as o from t right join other using (id)
