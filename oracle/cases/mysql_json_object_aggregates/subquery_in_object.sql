select json_object('owner', o.name, 'costs', (select json_objectagg(h.tag, h.cost) from holdings h where h.owner_id = o.id)) as j from owners o
