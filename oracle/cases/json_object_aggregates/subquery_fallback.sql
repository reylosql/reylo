select o.id, (select coalesce(jsonb_object_agg(h.tag, h.cost), '{}') from holdings h where h.owner_id = o.id) as costs from owners o
