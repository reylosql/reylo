select (select json_object('k', t1.doc->'$.kind') from t t1 where t1.id < :m having count(*) >= 0) as o from nodoc
