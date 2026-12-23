select json_object('y', (select json_object('k', t.doc->'$.kind')), 'n', count(*)) as o from t where t.id < :m
