select o.id, (select json_objectagg(h.tag, o.name) from holdings h where h.owner_id = o.id) as names from owners o
