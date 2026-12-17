select x.k, x.o from other o left join (select id, doc->>'$.kind' as k, json_object('k', doc->'$.kind') as o from t) x on x.id = o.id
