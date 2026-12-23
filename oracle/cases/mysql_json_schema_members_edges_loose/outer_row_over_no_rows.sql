select (select json_object('k', t.doc->'$.kind')) as o, (select t.doc->>'$.kind') as k, count(*) as n from t where t.id < :m
