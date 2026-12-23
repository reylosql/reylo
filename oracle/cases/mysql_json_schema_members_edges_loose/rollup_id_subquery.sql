select (select json_object('k', t.doc->'$.kind')) as o from t group by t.id with rollup
