select doc->>'$.kind' as k, json_object('k', doc->'$.kind', 'p', doc->>'$.sub.plan') as o, json_array(doc->>'$.kind', count(*)) as a from t group by team
