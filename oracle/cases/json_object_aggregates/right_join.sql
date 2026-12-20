select jsonb_object_agg(h.id, o.name) as names from owners o right join holdings h on h.owner_id = o.id
