select (select json_object('y', (select json_object('k', t.doc->'$.kind')), 'n', count(*)) from nodoc n where n.id < :m) as o from t
