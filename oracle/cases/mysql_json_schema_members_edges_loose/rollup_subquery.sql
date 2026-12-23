select (select json_object('k', t2.doc->'$.kind', 'n', count(*)) from t t2 group by t2.doc->'$.kind' with rollup order by grouping(t2.doc->'$.kind') desc limit 1) as o from nodoc
