select doc->'$.kind' as kind, json_arrayagg(doc->'$.customer') as customers from tickets group by team with rollup
