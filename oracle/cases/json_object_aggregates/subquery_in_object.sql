select jsonb_build_object('owner', o.name, 'costs', (select jsonb_object_agg(h.tag, h.cost) from holdings h where h.owner_id = o.id)) as j from owners o
