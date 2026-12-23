select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o from t group by id having count(*) > 0
