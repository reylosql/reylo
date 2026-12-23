select json_object('x', (select json_object('k', t.doc->'$.kind') from t t2 where t2.id = 1)) as v from other t
