select o.id, (select jsonb_object_agg(o.name, h.cost) from holdings h where h.owner_id = o.id) as costs from owners o
