select o.id, (select jsonb_agg(json_array(select o.name from owners o)) from holdings x where x.owner_id = o.id) as names from owners o group by o.id
