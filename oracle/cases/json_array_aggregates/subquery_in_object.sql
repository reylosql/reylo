select jsonb_build_object('id', o.id, 'costs', (select jsonb_agg_strict(h.cost) from holdings h where h.owner_id = o.id)) as doc from owners o
