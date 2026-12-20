select o.id, (select jsonb_build_object('names', json_arrayagg(o.name)) from holdings x where x.owner_id = o.id limit 1) as doc from owners o group by o.id
