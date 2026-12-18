select o.id, (select jsonb_build_object('n', count(*), 'names', json_arrayagg(o.name order by x.id)) from holdings x where x.owner_id = o.id) as doc from owners o group by o.id
