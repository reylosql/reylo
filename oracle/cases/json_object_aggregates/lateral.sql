select o.id, c.costs from owners o cross join lateral (select jsonb_object_agg(h.tag, h.cost) as costs from holdings h where h.owner_id = o.id) c
