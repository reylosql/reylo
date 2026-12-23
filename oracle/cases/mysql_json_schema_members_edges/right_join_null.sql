select t.doc->>'$.kind' as k, json_object('k', t.doc->'$.kind', 'p', t.doc->>'$.sub.plan') as o from t right join other o on t.id = o.id
