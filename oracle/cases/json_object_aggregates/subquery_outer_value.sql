select o.id, (select jsonb_object_agg(h.tag, o.name) from holdings h where h.owner_id = o.id) as names from owners o
