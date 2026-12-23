select json_object('x', (with t as (select id, opt as doc from t) select json_object('k', t.doc->'$.kind') from t order by t.id desc limit 1)) as v from nodoc
