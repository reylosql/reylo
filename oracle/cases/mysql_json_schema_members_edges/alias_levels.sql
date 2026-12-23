select (select json_object('k', t.doc->'$.kind') from other t limit 1) as o from t
