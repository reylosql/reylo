with x as (select id, doc->>'$.kind' as k from t) select x.k, json_object('k', x.k) as o from other o left join x on x.id = o.id
