select o.id, (select jsonb_object_agg(h.tag, h.cost) from holdings h where h.owner_id = o.id group by h.owner_id) as costs from owners o
