select json_object('x', (select json_object('k', doc->'$.kind') from other where other.id = t.id limit 1)) as v from t
