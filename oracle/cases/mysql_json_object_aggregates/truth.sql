select json_objectagg(id, qty > 2) as big, json_objectagg(id, json_object('t', qty > 2)) as nested from items
