select doc->>'$.k\ind' as k, json_object('k', doc->'$.k\ind') as o from t
