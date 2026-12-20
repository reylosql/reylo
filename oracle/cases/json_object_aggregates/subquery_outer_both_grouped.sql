select o.id, (select jsonb_object_agg(o.name, o.id) from holdings h limit 1) as ids from owners o group by o.id
