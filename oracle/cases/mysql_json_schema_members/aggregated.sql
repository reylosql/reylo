select json_arrayagg(doc->'$.customer') as customers, json_arrayagg(doc->>'$.kind') as kinds from tickets
