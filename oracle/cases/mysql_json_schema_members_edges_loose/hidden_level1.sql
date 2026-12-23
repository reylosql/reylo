select (select json_object('k', t1.doc->'$.kind', 'n', (select count(t1.id))) from t t1 where t1.id < :m) as o from nodoc
