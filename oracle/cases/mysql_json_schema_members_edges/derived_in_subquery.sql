select json_object('x', (select json_object('k', x.doc->'$.kind') from (select id, opt as doc from t) x order by x.id desc limit 1)) as v from nodoc
