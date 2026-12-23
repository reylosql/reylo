select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o, (select 1 from nodoc where count(t.id) >= 0 limit 1) as z from t where t.id < :m
