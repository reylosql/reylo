select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o from t where id < :m having count(*) >= 0
