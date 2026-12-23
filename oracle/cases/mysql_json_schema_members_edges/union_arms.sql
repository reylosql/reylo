select doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o from t union all select 'zzz', json_object('k', 'zzz')
