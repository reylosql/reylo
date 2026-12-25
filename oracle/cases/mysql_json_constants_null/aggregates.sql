select json_arrayagg(null) as items, json_objectagg(kind, null) as held, json_arrayagg(json_object('id', id, 'none', null)) as docs from payment
