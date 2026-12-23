select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o from t natural right join other
