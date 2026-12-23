select doc->>'$.kind' as k, json_object('k', doc->>'$.kind', 'n', count(*)) as o from t group by doc->>'$.kind' with rollup
