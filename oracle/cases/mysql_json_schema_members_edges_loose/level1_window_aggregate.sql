select (select json_object('y', (select json_object('k', t1.doc->'$.kind')), 'r', row_number() over (order by count(*))) from t t1 where t1.id < :m) as o from nodoc
