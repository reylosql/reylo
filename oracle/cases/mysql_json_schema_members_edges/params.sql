select doc->>'$.kind' as k, json_object('k', doc->'$.kind', 'p', :p) as o from t where doc->>'$.kind' <> :k
