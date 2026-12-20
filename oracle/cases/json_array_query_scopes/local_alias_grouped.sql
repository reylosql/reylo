select o.id, (select jsonb_build_object('n', count(*), 'costs', jsonb_agg(json_array(select h.cost from holdings h))) from holdings x where x.owner_id = o.id) as doc from owners o group by o.id
