select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o, sum(count(*)) over () as s from t where id < :m
