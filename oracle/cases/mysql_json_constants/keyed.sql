select json_object(kind, 'x', concat(kind, '2'), 'y') as doc, json_objectagg(kind, 'z') as held from payment group by kind
