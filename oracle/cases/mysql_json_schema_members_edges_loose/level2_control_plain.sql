select (select json_object('y', (select json_object('i', t1.id, 'd', t1.doc, 't', t1.team)), 'n', count(*)) from t t1 where t1.id < :m) as o from nodoc
