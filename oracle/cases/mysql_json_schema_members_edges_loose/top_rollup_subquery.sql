select json_object('y', (select json_object('k', doc->>'$.kind')), 'n', count(*)) as o from t group by doc->>'$.kind' with rollup
