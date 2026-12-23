select (select json_object('y', (select json_object('k', t1.doc->'$.kind', 'c', (select count(t1.id))))) from t t1 where t1.id < :m) as o from nodoc
