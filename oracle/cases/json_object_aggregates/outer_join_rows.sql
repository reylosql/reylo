select o.id, jsonb_object_agg(coalesce(h.tag, 'none'), to_jsonb(h)) as rows from owners o left join holdings h on h.owner_id = o.id group by o.id
