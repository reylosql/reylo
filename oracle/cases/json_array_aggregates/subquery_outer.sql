select o.id, jsonb_build_object('names', (select json_arrayagg(o.name))) as doc from owners o group by o.id
