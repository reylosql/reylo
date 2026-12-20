select o.id, (select jsonb_agg(x.cost) from holdings x where x.owner_id = o.id having count(json_array(select x.id from items x where x.id = o.id)) > 0) as costs from owners o group by o.id
