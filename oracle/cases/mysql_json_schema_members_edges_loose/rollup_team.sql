select json_object('k', (select t.doc->>'$.kind')) as o, t.doc->>'$.kind' as k, json_object('p', t.doc->'$.sub.plan') as p from t group by team with rollup
