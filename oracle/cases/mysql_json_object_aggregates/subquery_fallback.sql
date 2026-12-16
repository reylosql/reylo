select o.id, (select coalesce(json_objectagg(h.tag, h.cost), json_object()) from holdings h where h.owner_id = o.id) as costs from owners o
