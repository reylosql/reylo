select (select json_object('y', (select t1.doc->>'$.kind'), 'z', (select t1.doc->'$.sub'), 'n', count(*)) from t t1 where t1.id < :m) as o from nodoc
