select json_arrayagg(doc->'$.customer') as customers, doc->>'$.kind' as kind from tickets group by id
