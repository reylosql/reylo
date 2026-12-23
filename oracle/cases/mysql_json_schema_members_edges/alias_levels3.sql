select json_object('x', (select json_object('k', t.doc->'$.kind') from t where t.id = 1)) as v from other t
