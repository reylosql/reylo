select json_object('x', (select json_object('k', doc->'$.kind', 'n', note) from nodoc where nodoc.id = t.id)) as v from t
