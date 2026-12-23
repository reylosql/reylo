select (select json_object('k', t1.doc->'$.kind', 'n', count(*)) from t t1 where t1.id < :m) as o from nodoc
