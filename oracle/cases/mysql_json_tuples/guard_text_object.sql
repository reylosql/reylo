select json_object('pair', ifnull(json_array(id, price), '[]'), 'ids', (select coalesce(json_arrayagg(f.id), '[]') from entries f where f.id <= e.id)) as doc from entries e
