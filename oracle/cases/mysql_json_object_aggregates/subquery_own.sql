select o.id, (select json_objectagg(h.tag, h.cost) from holdings h where h.owner_id = o.id) as costs from owners o
